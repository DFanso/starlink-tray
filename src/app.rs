//! Application state: polling, tray updates, popup and sign-in windows.

use std::{
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use chrono::{Local, Utc};
use futures::StreamExt as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::{
    dish,
    popup::Popup,
    session::{self, ORIGIN, Session, SignIn, is_signed_in},
    settings::{self, Settings},
    speedtest::{self, SpeedResult},
    starlink::{self, Ids, Outcome},
    status::{ServiceInfo, Telemetry},
    tray::{Tray, TrayAction},
    usage::Usage,
};

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Ok,
    SignInRequired,
    Error(String),
}

/// Last known data, also cached on disk so the UI has something to show at start-up.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub usage: Option<Usage>,
    pub telemetry: Option<Telemetry>,
    pub service: Option<ServiceInfo>,
    pub outage: bool,
    #[serde(default)]
    pub speedtest: Option<SpeedResult>,
    /// Recent speed test results, newest last.
    #[serde(default)]
    pub speed_history: Vec<SpeedResult>,
}

/// Overall connection health, used for the tray dot and the popup status pill.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Health {
    Unknown,
    Online,
    Degraded,
    Offline,
}

impl Snapshot {
    pub fn alerts(&self) -> Vec<String> {
        let t = self.telemetry.as_ref();
        t.and_then(|t| t.dish.as_ref())
            .map(|d| d.alerts.clone())
            .unwrap_or_default()
            .into_iter()
            .chain(
                t.and_then(|t| t.router.as_ref())
                    .map(|r| r.alerts.clone())
                    .unwrap_or_default(),
            )
            .collect()
    }

    pub fn health(&self) -> Health {
        let Some(dish) = self.telemetry.as_ref().and_then(|t| t.dish.as_ref()) else {
            return Health::Unknown;
        };
        if !dish.online_at(Utc::now()) {
            Health::Offline
        } else if self.outage || !self.alerts().is_empty() {
            Health::Degraded
        } else {
            Health::Online
        }
    }
}

/// How often dish telemetry is re-fetched while the popup is open.
const LIVE_EVERY: Duration = Duration::from_secs(15);

pub struct AppState {
    pub settings: Settings,
    pub data: Snapshot,
    pub status: Status,
    pub busy: bool,
    /// Running speed test, if any.
    pub speed_run: Option<Arc<speedtest::Run>>,
    pub speed_error: Option<String>,
    /// Local dish API (only reachable on the Starlink network).
    dish: Option<Arc<dish::Monitor>>,
    dish_version: u64,
    pub pinger: Option<Arc<crate::pinger::Pinger>>,
    pub sky: Option<Arc<crate::sky::Tracker>>,
    /// Obstruction-map reset in flight, and the outcome of the last one.
    pub map_reset_busy: bool,
    pub map_reset_note: Option<Result<chrono::DateTime<Local>, String>>,
    /// Where the last dish-history export went (or why it failed).
    pub export_note: Option<Result<std::path::PathBuf, String>>,
    notifier: crate::notify::Notifier,
    pub local: dish::Data,
    /// Obstruction map rendered for the popup.
    pub map_image: Option<Arc<Image>>,
    /// A live telemetry poll (popup open) is in flight.
    live_busy: bool,
    pub last_refresh: Option<Instant>,
    pub popup_closed_at: Option<Instant>,
    session: Option<Entity<Session>>,
    ids: Ids,
    tray: Option<Tray>,
    pub(crate) popup: Option<AnyWindowHandle>,
    pub(crate) dashboard: Option<AnyWindowHandle>,
    sign_in: Option<WindowHandle<SignIn>>,
    /// The sign-in window was already opened automatically for this "signed out" episode.
    sign_in_prompted: bool,
}

/// Keeps the state entity alive for the lifetime of the app.
struct Global(#[allow(dead_code)] Entity<AppState>);
impl gpui_kit::Global for Global {}

impl AppState {
    pub fn start(cx: &mut App) {
        let state = cx.new(AppState::new);
        cx.set_global(Global(state.clone()));
        if crate::demo::mode().is_none() {
            match crate::instance::requested() {
                crate::instance::Request::Dashboard => {
                    state.update(cx, |s, cx| s.open_dashboard(cx))
                }
                crate::instance::Request::SignIn => state.update(cx, |s, cx| s.open_sign_in(cx)),
                crate::instance::Request::Popup => {}
            }
        }
    }

    fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            settings: Settings::load(),
            data: settings::load_cache().unwrap_or_default(),
            status: Status::Ok,
            busy: false,
            live_busy: false,
            speed_run: None,
            speed_error: None,
            dish: None,
            dish_version: 0,
            pinger: None,
            sky: None,
            map_reset_busy: false,
            map_reset_note: None,
            export_note: None,
            notifier: Default::default(),
            local: dish::Data::default(),
            map_image: None,
            last_refresh: None,
            popup_closed_at: None,
            session: None,
            ids: Ids::default(),
            tray: None,
            popup: None,
            dashboard: None,
            sign_in: None,
            sign_in_prompted: false,
        };

        if crate::demo::mode().is_some() {
            this.data = crate::demo::snapshot();
            this.last_refresh = Some(Instant::now());
            this.local = crate::demo::dish_data();
            this.map_image = this.local.map.as_ref().map(|m| {
                Arc::new(Image::from_bytes(
                    ImageFormat::Png,
                    crate::obstruction::render_png(m),
                ))
            });
            this.pinger = Some(crate::demo::pinger());
            let sky = crate::sky::Tracker::start();
            sky.demo.store(true, Ordering::Relaxed);
            sky.active.store(true, Ordering::Relaxed);
            let (lat, lon) = crate::demo::LOCATION;
            sky.set_observer(Some(crate::sky::Observer {
                lat,
                lon,
                alt_km: 0.0,
            }));
            this.sky = Some(sky);
            // Keep the made-up dish status "live".
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    let alive = this.update(cx, |s, cx| {
                        if let Some(st) = &mut s.local.status {
                            st.at = Some(Utc::now());
                        }
                        cx.notify();
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            })
            .detach();
            let state = cx.entity();
            if crate::instance::requested() == crate::instance::Request::Dashboard {
                cx.defer(
                    move |cx| match crate::dashboard::Dashboard::open(state.clone(), cx) {
                        Ok(handle) => state.update(cx, |s, _| s.dashboard = Some(handle)),
                        Err(e) => log::error!("dashboard failed: {e:#}"),
                    },
                );
            } else {
                cx.defer(move |cx| match Popup::open(state.clone(), cx) {
                    Ok(handle) => state.update(cx, |s, _| s.popup = Some(handle)),
                    Err(e) => log::error!("popup failed: {e:#}"),
                });
            }
            return this;
        }

        // The session webview must exist before the tray on Linux: building it initializes GTK,
        // which the tray (libappindicator) needs.
        match Session::open(cx) {
            Ok(s) => this.session = Some(s),
            Err(e) => {
                log::error!("session webview failed: {e:#}");
                this.status = Status::Error(format!("webview unavailable: {e}"));
            }
        }

        this.dish = Some(dish::Monitor::start());
        this.pinger = Some(crate::pinger::Pinger::start());
        this.sky = Some(crate::sky::Tracker::start());

        match Tray::new(this.settings.icon_shows_usage, this.settings.notifications) {
            Ok(t) => this.tray = Some(t),
            Err(e) => {
                log::error!("tray icon failed: {e:#}");
                cx.quit();
            }
        }
        // Keep the login item pointing at this copy of the app (it may have been moved or
        // replaced). Debug builds leave it alone.
        if !cfg!(debug_assertions)
            && settings::start_at_login()
            && let Err(e) = settings::set_start_at_login(true)
        {
            log::warn!("start-at-login refresh: {e:#}");
        }
        this.update_tray();

        // Tray / menu events arrive on global channels; drain them on the UI thread.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                if this.update(cx, |s, cx| s.poll_tray(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // Pick up local dish data as it arrives.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                if this.update(cx, |s, cx| s.sync_dish(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // While the popup is open and the dish isn't reachable locally, keep the account's dish
        // telemetry fresh (new samples every 15 s).
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LIVE_EVERY).await;
                let Ok(()) = this.update(cx, |s, cx| {
                    if s.popup.is_some() && s.local.live().is_none() {
                        s.refresh_telemetry(cx);
                    }
                }) else {
                    break;
                };
            }
        })
        .detach();

        // Periodic refresh (first one shortly after start-up). Also re-renders the tray every
        // minute so "online" / cycle progress stay current between refreshes.
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |s, cx| s.refresh(cx));
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(60))
                    .await;
                let Ok(()) = this.update(cx, |s, cx| {
                    let every = Duration::from_secs(s.settings.refresh_minutes.max(1) * 60);
                    if s.last_refresh.is_none_or(|t| t.elapsed() >= every) {
                        s.refresh(cx);
                    } else {
                        s.update_tray();
                        cx.notify();
                    }
                }) else {
                    break;
                };
            }
        })
        .detach();

        this
    }

    fn notify(&self, notes: Vec<crate::notify::Note>) {
        if self.settings.notifications {
            notes.into_iter().for_each(crate::notify::show);
        }
    }

    fn update_tray(&self) {
        if let Some(tray) = &self.tray {
            let (health, latency) = self.connection();
            tray.update(
                &self.data,
                &self.status,
                health,
                latency,
                self.busy,
                self.settings.icon_shows_usage,
                self.settings.notifications,
            );
        }
    }

    fn sync_dish(&mut self, cx: &mut Context<Self>) {
        if let Some(pinger) = &self.pinger {
            pinger
                .fast
                .store(self.dashboard.is_some(), Ordering::Relaxed);
        }
        if let Some(sky) = &self.sky {
            sky.active
                .store(self.dashboard.is_some(), Ordering::Relaxed);
            sky.set_observer(self.data.service.as_ref().and_then(|s| s.location).map(
                |(lat, lon)| crate::sky::Observer {
                    lat,
                    lon,
                    alt_km: 0.0,
                },
            ));
        }
        let Some(monitor) = self.dish.clone() else {
            return;
        };
        monitor.fast.store(
            self.popup.is_some() || self.dashboard.is_some(),
            Ordering::Relaxed,
        );
        let version = monitor.version();
        if version == self.dish_version {
            return;
        }
        self.dish_version = version;
        let data = monitor.data();
        let map_changed = match (&data.map, &self.local.map) {
            (Some(a), Some(b)) => a.snr != b.snr,
            (a, b) => a.is_some() != b.is_some(),
        };
        if map_changed {
            self.map_image = data.map.as_ref().map(|m| {
                Arc::new(Image::from_bytes(
                    ImageFormat::Png,
                    crate::obstruction::render_png(m),
                ))
            });
        }
        if let (Some(sky), Some((from, to, before, after))) = (&self.sky, &data.slot_pair) {
            sky.slot_maps(*from, *to, before.clone(), after.clone());
        }
        self.local = data;
        let notes = self.notifier.dish(self.local.live(), Instant::now());
        self.notify(notes);
        self.update_tray();
        cx.notify();
    }

    /// Health and latency, from the dish itself when it's reachable, else from the account API.
    pub fn connection(&self) -> (Health, Option<f64>) {
        if let Some(st) = self.local.live() {
            let health = if st.outage.is_some() {
                Health::Offline
            } else if self.data.outage || !st.alerts.is_empty() {
                Health::Degraded
            } else {
                Health::Online
            };
            return (health, st.latency_ms);
        }
        let latency = self
            .data
            .telemetry
            .as_ref()
            .and_then(|t| t.dish.as_ref())
            .and_then(|d| d.latency_ms);
        (self.data.health(), latency)
    }

    pub fn alerts(&self) -> Vec<String> {
        match self.local.live() {
            Some(st) => st.alerts.clone(),
            None => self.data.alerts(),
        }
    }

    /// Whether Starlink's own (router) speed test is likely available.
    pub fn on_starlink_lan(&self) -> bool {
        self.local.live().is_some()
    }

    fn poll_tray(&mut self, cx: &mut Context<Self>) {
        match crate::instance::take_request() {
            Some(crate::instance::Request::Popup) if self.popup.is_none() => self.toggle_popup(cx),
            Some(crate::instance::Request::Dashboard) => self.open_dashboard(cx),
            Some(crate::instance::Request::SignIn) => self.open_sign_in(cx),
            _ => {}
        }
        let Some(tray) = &self.tray else { return };
        for action in tray.poll() {
            match action {
                TrayAction::TogglePopup => self.toggle_popup(cx),
                TrayAction::Refresh => self.refresh(cx),
                TrayAction::Dashboard => self.open_dashboard(cx),
                TrayAction::SpeedTest => {
                    self.start_speedtest(false, cx);
                    if self.popup.is_none() {
                        self.toggle_popup(cx);
                    }
                }
                TrayAction::OpenAccount => self.open_account(cx),
                TrayAction::SignIn => self.open_sign_in(cx),
                TrayAction::ToggleIconUsage => {
                    self.settings.icon_shows_usage = !self.settings.icon_shows_usage;
                    self.settings.save();
                    self.update_tray();
                }
                TrayAction::ToggleStartAtLogin => {
                    let enable = !settings::start_at_login();
                    if let Err(e) = settings::set_start_at_login(enable) {
                        log::error!("start-at-login: {e:#}");
                    }
                    self.update_tray();
                }
                TrayAction::ToggleNotifications => {
                    self.settings.notifications = !self.settings.notifications;
                    self.settings.save();
                    self.update_tray();
                }
                TrayAction::Quit => cx.quit(),
            }
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if self.busy {
            return;
        }
        self.busy = true;
        self.last_refresh = Some(Instant::now());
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
                    Ok(Outcome::Data(usage, extras)) => {
                        log::info!(
                            "usage {:.1} GB; dish online: {:?}",
                            usage.total_gb,
                            extras
                                .telemetry
                                .as_ref()
                                .and_then(|t| t.dish.as_ref())
                                .map(|d| d.online())
                        );
                        s.data.usage = Some(usage);
                        // Keep previous telemetry / service info if this round failed to get them.
                        if extras.telemetry.is_some() {
                            s.data.telemetry = extras.telemetry;
                        }
                        if extras.service.is_some() {
                            s.data.service = extras.service;
                        }
                        s.data.outage = extras.outage;
                        settings::save_cache(&s.data);
                        let notes = s.notifier.usage(s.data.usage.as_ref());
                        s.notify(notes);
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

    /// Runs Starlink's router speed test when on the Starlink network (measures the Starlink link),
    /// else, or with `this_pc`, the Cloudflare test from this computer.
    pub fn start_speedtest(&mut self, this_pc: bool, cx: &mut Context<Self>) {
        if self.speed_run.is_some() {
            return;
        }
        let use_router = !this_pc && self.on_starlink_lan();
        // Typical latency: median of the last 30 s from the dish.
        let ping = self.local.history.as_ref().and_then(|h| {
            let mut v: Vec<f64> = h
                .latency_ms
                .iter()
                .rev()
                .take(30)
                .filter(|x| **x > 0.0)
                .map(|x| *x as f64)
                .collect();
            v.sort_by(|a, b| a.total_cmp(b));
            v.get(v.len() / 2).copied()
        });
        let run = Arc::new(speedtest::Run::default());
        self.speed_run = Some(run.clone());
        self.speed_error = None;
        cx.notify();

        let (tx, mut rx) = futures::channel::oneshot::channel();
        let worker = run.clone();
        std::thread::spawn(move || {
            let result = if use_router {
                match dish::router_speedtest(&worker, ping) {
                    Err(e) if e.to_string() != "cancelled" => {
                        log::warn!("router speed test failed, using Cloudflare: {e:#}");
                        speedtest::run(&worker)
                    }
                    r => r,
                }
            } else {
                speedtest::run(&worker)
            };
            let _ = tx.send(result);
        });
        log::info!(
            "speed test started ({})",
            if use_router { "router" } else { "Cloudflare" }
        );
        cx.spawn(async move |this, cx| {
            let result = loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                match rx.try_recv() {
                    Ok(Some(r)) => break r,
                    Ok(None) => {
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            return;
                        }
                    }
                    Err(_) => break Err(anyhow::anyhow!("speed test stopped")),
                }
            };
            this.update(cx, |s, cx| {
                s.speed_run = None;
                match result {
                    Ok(r) => {
                        log::info!(
                            "speed test: down {:.1} up {:.1} Mbps, ping {:.0} ms, {:?} bytes via {:?}",
                            r.down_mbps,
                            r.up_mbps,
                            r.ping_ms,
                            r.bytes,
                            r.server
                        );
                        s.data.speed_history.push(r.clone());
                        let excess = s.data.speed_history.len().saturating_sub(50);
                        s.data.speed_history.drain(..excess);
                        s.data.speedtest = Some(r);
                        settings::save_cache(&s.data);
                        s.update_tray();
                    }
                    Err(e) if e.to_string() == "cancelled" => {}
                    Err(e) => {
                        log::warn!("speed test failed: {e:#}");
                        s.speed_error = Some(e.to_string());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn stop_speedtest(&mut self) {
        if let Some(run) = &self.speed_run {
            run.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Re-fetches only dish / router telemetry (cheap; used while the popup is open).
    pub fn refresh_telemetry(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.live_busy || !matches!(self.status, Status::Ok) {
            return;
        }
        let (Some(session), Some(service)) = (self.session.clone(), self.data.service.clone())
        else {
            return;
        };
        self.live_busy = true;
        cx.spawn(async move |this, cx| {
            let telemetry = starlink::get_telemetry(&session, &service, cx).await;
            this.update(cx, |s, cx| {
                s.live_busy = false;
                if telemetry.is_some() {
                    s.data.telemetry = telemetry;
                    s.update_tray();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Resets the dish's obstruction map so it paints fresh arcs again, which is what lets the sky
    /// view identify the satellite the dish is connected to. Only ever done on the user's request.
    pub fn reset_obstruction_map(&mut self, cx: &mut Context<Self>) {
        if self.map_reset_busy || crate::demo::mode().is_some() {
            return;
        }
        self.map_reset_busy = true;
        cx.notify();
        let task = cx.background_spawn(async move { dish::clear_obstruction_map() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.map_reset_busy = false;
                s.map_reset_note = Some(match result {
                    Ok(()) => {
                        log::info!("dish obstruction map reset");
                        Ok(Local::now())
                    }
                    Err(e) => {
                        log::warn!("reset obstruction map: {e:#}");
                        Err(format!("{e:#}"))
                    }
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Saves the dish's last 15 minutes (one row per second) as CSV in Downloads and shows it.
    pub fn export_history(&mut self, cx: &mut Context<Self>) {
        let result = (|| -> anyhow::Result<std::path::PathBuf> {
            let h = self
                .local
                .history
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("no dish history yet"))?;
            let end = self
                .local
                .status
                .as_ref()
                .and_then(|s| s.at)
                .unwrap_or_else(Utc::now);
            let csv = h.to_csv(end);
            let dir = dirs::download_dir().unwrap_or_else(settings::data_dir);
            let path = dir.join(format!(
                "starlink-dish-{}.csv",
                Local::now().format("%Y%m%d-%H%M%S")
            ));
            std::fs::write(&path, csv)?;
            Ok(path)
        })();
        match &result {
            Ok(path) => {
                log::info!("exported dish history to {}", path.display());
                cx.reveal_path(path);
            }
            Err(e) => log::warn!("export dish history: {e:#}"),
        }
        self.export_note = Some(result.map_err(|e| format!("{e:#}")));
        cx.notify();
    }

    pub fn open_dashboard(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.dashboard
            && handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        if let Some(monitor) = &self.dish {
            monitor.fast.store(true, Ordering::Relaxed);
        }
        let state = cx.entity();
        cx.defer(
            move |cx| match crate::dashboard::Dashboard::open(state.clone(), cx) {
                Ok(handle) => state.update(cx, |s, _| s.dashboard = Some(handle)),
                Err(e) => log::error!("dashboard failed: {e:#}"),
            },
        );
    }

    pub fn open_account(&mut self, cx: &mut Context<Self>) {
        let url = match &self.data.usage {
            Some(u) => format!("{ORIGIN}/account/service-line/{}", u.service_line),
            None => session::ACCOUNT_URL.to_string(),
        };
        cx.open_url(&url);
    }

    /// "Updated 11:32" / "Updated Nov 29 22:10".
    pub fn updated_label(&self) -> Option<String> {
        let at = self.data.usage.as_ref()?.fetched_at;
        Some(if at.date_naive() == Local::now().date_naive() {
            format!("Updated {}", at.format("%H:%M"))
        } else {
            format!("Updated {}", at.format("%b %-d %H:%M"))
        })
    }

    fn toggle_popup(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.popup.take()
            && handle
                .update(cx, |_, window, _| window.remove_window())
                .is_ok()
        {
            return;
        }
        // On Windows clicking the tray icon first deactivates (and so closes) the popup; don't
        // immediately reopen it from that same click.
        if self
            .popup_closed_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(500))
        {
            return;
        }
        // Opening the popup is a good moment to freshen everything; at least get live dish data.
        if self
            .last_refresh
            .is_none_or(|t| t.elapsed() > Duration::from_secs(120))
        {
            self.refresh(cx);
        } else {
            self.refresh_telemetry(cx);
        }
        if let Some(monitor) = &self.dish {
            monitor.fast.store(true, Ordering::Relaxed);
        }
        let state = cx.entity();
        cx.defer(move |cx| match Popup::open(state.clone(), cx) {
            Ok(handle) => state.update(cx, |s, _| s.popup = Some(handle)),
            Err(e) => log::error!("popup failed: {e:#}"),
        });
    }

    pub fn open_sign_in(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.sign_in
            && handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        let state = cx.entity();
        // Build the webview from a task of its own, never from inside another window's event
        // handler (e.g. the popup's Sign in button): creating a WebView2 pumps Windows messages,
        // and a GPUI task that runs in that nested loop while the handler holds the app panics,
        // which aborts the whole process.
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
            cx.update(|cx| open_sign_in_window(state, cx));
        })
        .detach();
    }
}

fn open_sign_in_window(state: Entity<AppState>, cx: &mut App) {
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
            let Some(session) = state.read_with(cx, |s, _| s.session.clone()) else {
                break;
            };
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let signed_in =
                Session::fetch(&session, "/api/auth/auth/user", Duration::from_secs(10), cx)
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
}
