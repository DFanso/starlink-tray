//! Application state: polling, tray updates, popup and sign-in windows.

use std::time::{Duration, Instant};

use futures::StreamExt as _;
use gpui_kit::*;

use crate::{
    popup::Popup,
    session::{self, ORIGIN, Session, SignIn, is_signed_in},
    settings::{self, Settings},
    starlink::{self, Ids, Outcome},
    tray::{Tray, TrayAction},
    usage::Usage,
};

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Ok,
    SignInRequired,
    Error(String),
}

pub struct AppState {
    pub settings: Settings,
    pub usage: Option<Usage>,
    pub status: Status,
    pub busy: bool,
    pub popup_closed_at: Option<Instant>,
    session: Option<Entity<Session>>,
    ids: Ids,
    tray: Option<Tray>,
    popup: Option<AnyWindowHandle>,
    sign_in: Option<WindowHandle<SignIn>>,
    /// The user was already shown the sign-in window once for this "signed out" episode.
    sign_in_prompted: bool,
}

/// Keeps the state entity alive for the lifetime of the app.
struct Global(#[allow(dead_code)] Entity<AppState>);
impl gpui_kit::Global for Global {}

impl AppState {
    pub fn start(cx: &mut App) {
        let state = cx.new(AppState::new);
        cx.set_global(Global(state));
    }

    fn new(cx: &mut Context<Self>) -> Self {
        let settings = Settings::load();
        let mut this = Self {
            settings,
            usage: settings::load_cache(),
            status: Status::Ok,
            busy: false,
            popup_closed_at: None,
            session: None,
            ids: Ids::default(),
            tray: None,
            popup: None,
            sign_in: None,
            sign_in_prompted: false,
        };

        // The session webview must exist before the tray on Linux: building it initializes GTK,
        // which the tray (libappindicator) needs.
        match Session::open(cx) {
            Ok(s) => this.session = Some(s),
            Err(e) => {
                log::error!("session webview failed: {e:#}");
                this.status = Status::Error(format!("webview unavailable: {e}"));
            }
        }

        match Tray::new() {
            Ok(t) => this.tray = Some(t),
            Err(e) => {
                log::error!("tray icon failed: {e:#}");
                cx.quit();
            }
        }
        this.update_tray();

        // Tray / menu events arrive on global channels; drain them on the UI thread.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(120)).await;
                if this.update(cx, |s, cx| s.poll_tray(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // Periodic refresh (first one shortly after start-up).
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            loop {
                let Ok(minutes) = this.update(cx, |s, cx| {
                    s.refresh(cx);
                    s.settings.refresh_minutes.max(1)
                }) else {
                    break;
                };
                cx.background_executor().timer(Duration::from_secs(minutes * 60)).await;
            }
        })
        .detach();

        this
    }

    fn update_tray(&self) {
        if let Some(tray) = &self.tray {
            tray.update(self.usage.as_ref(), &self.status, self.busy);
        }
    }

    fn poll_tray(&mut self, cx: &mut Context<Self>) {
        let Some(tray) = &self.tray else { return };
        for action in tray.poll() {
            match action {
                TrayAction::TogglePopup => self.toggle_popup(cx),
                TrayAction::Refresh => self.refresh(cx),
                TrayAction::OpenAccount => self.open_account(cx),
                TrayAction::SignIn => self.open_sign_in(cx),
                TrayAction::ToggleStartAtLogin => {
                    let enable = !settings::start_at_login();
                    if let Err(e) = settings::set_start_at_login(enable) {
                        log::error!("start-at-login: {e:#}");
                    }
                    if let Some(tray) = &self.tray {
                        tray.set_start_at_login_checked(settings::start_at_login());
                    }
                }
                TrayAction::Quit => cx.quit(),
            }
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        if self.busy {
            return;
        }
        self.busy = true;
        self.update_tray();
        cx.notify();

        let sl = self.settings.service_line.clone();
        let mut ids = self.ids.clone();
        cx.spawn(async move |this, cx| {
            let result = starlink::get_usage(&session, sl, &mut ids, cx).await;
            this.update(cx, |s, cx| {
                s.busy = false;
                s.ids = ids;
                match result {
                    Ok(Outcome::Usage(u)) => {
                        log::info!("usage: {:.1} GB this cycle", u.total_gb);
                        settings::save_cache(&u);
                        s.usage = Some(u);
                        s.status = Status::Ok;
                        s.sign_in_prompted = false;
                    }
                    Ok(Outcome::SignInRequired) => {
                        log::info!("sign-in required");
                        s.status = Status::SignInRequired;
                        // Open the sign-in window once on its own; after that the user can use
                        // the tray menu or the popup button.
                        if !s.sign_in_prompted {
                            s.sign_in_prompted = true;
                            s.open_sign_in(cx);
                        }
                    }
                    Err(e) => {
                        log::warn!("refresh failed: {e:#}");
                        s.status = Status::Error(e.to_string());
                    }
                }
                s.update_tray();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn open_account(&mut self, cx: &mut Context<Self>) {
        let url = match &self.usage {
            Some(u) => format!("{ORIGIN}/account/service-line/{}", u.service_line),
            None => session::ACCOUNT_URL.to_string(),
        };
        cx.open_url(&url);
    }

    fn toggle_popup(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.popup.take()
            && handle.update(cx, |_, window, _| window.remove_window()).is_ok()
        {
            return;
        }
        // On Windows clicking the tray icon first deactivates (and so closes) the popup; don't
        // immediately reopen it from that same click.
        if self.popup_closed_at.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        let state = cx.entity();
        cx.defer(move |cx| match Popup::open(state.clone(), cx) {
            Ok(handle) => state.update(cx, |s, _| s.popup = Some(handle)),
            Err(e) => log::error!("popup failed: {e:#}"),
        });
    }

    pub fn open_sign_in(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.sign_in
            && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
        {
            return;
        }
        let state = cx.entity();
        cx.defer(move |cx| {
            let (handle, mut loads) = match SignIn::open(cx) {
                Ok(v) => v,
                Err(e) => {
                    log::error!("sign-in window failed: {e:#}");
                    return;
                }
            };
            state.update(cx, |s, _| s.sign_in = Some(handle));

            // Watch the sign-in window; once it lands on an account page, check the session.
            cx.spawn(async move |cx| {
                while let Some(url) = loads.next().await {
                    if !url.starts_with(&format!("{ORIGIN}/account")) {
                        continue;
                    }
                    let Some(session) = state.read_with(cx, |s, _| s.session.clone()) else { break };
                    cx.background_executor().timer(Duration::from_millis(1500)).await;
                    let signed_in = Session::fetch(&session, "/api/auth/auth/user", Duration::from_secs(10), cx)
                        .await
                        .map(|r| is_signed_in(&r))
                        .unwrap_or(false);
                    if signed_in {
                        log::info!("signed in");
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                        break;
                    }
                }
                // Window closed by the user, or signed in.
                state.update(cx, |s, cx| {
                    s.sign_in = None;
                    s.refresh(cx);
                });
            })
            .detach();
        });
    }
}
