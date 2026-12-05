//! Browser session for starlink.com.
//!
//! Starlink's account API is authenticated with httpOnly session cookies set by its web
//! sign-in (with SSO redirects and bot protection), so instead of re-implementing that we keep a
//! real system webview (WebView2 / WKWebView / WebKitGTK via wry + gpui-webview) with a
//! persistent profile and run `fetch()` inside it. Results come back through wry's IPC channel.
//!
//! * [`Session`] lives in a hidden window for the whole app lifetime and performs the requests.
//! * [`SignIn`] is a normal window, opened on demand, where the user logs in. It shares the
//!   same profile, so once the login completes the hidden session sees the new cookies.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Duration,
};

use anyhow::{Result, anyhow, bail};
use futures::{
    channel::{mpsc, oneshot},
    future::{self, Either},
};
use gpui_kit::*;
use gpui_webview::WebView;
use serde::Deserialize;
use wry::{PageLoadEvent, WebContext, WebViewBuilder};

use crate::settings;

pub const ORIGIN: &str = "https://starlink.com";
/// A tiny same-origin document to run fetches from (a JSON endpoint, so no heavy SPA runs).
pub const ANCHOR_URL: &str = "https://starlink.com/api/auth/auth/user";
/// The real account page. Loading it lets Starlink's SSO silently renew an expired session.
pub const ACCOUNT_URL: &str = "https://starlink.com/account/home";

thread_local! {
    // One context so every webview shares the same persistent profile (required on Linux,
    // where each WebContext is its own WebKit data manager).
    static WEB_CONTEXT: RefCell<WebContext> =
        RefCell::new(WebContext::new(Some(settings::webview_dir())));
}

#[derive(Clone, Debug)]
pub struct FetchResult {
    pub status: u16,
    pub body: String,
}

impl FetchResult {
    pub fn is_json_ok(&self) -> bool {
        self.status == 200 && self.body.trim_start().starts_with('{')
    }
}

/// State shared with wry's (non-`Send`, main-thread) callbacks.
#[derive(Default)]
struct Bridge {
    next_id: Cell<u64>,
    pending: RefCell<HashMap<u64, oneshot::Sender<FetchResult>>>,
    load_waiters: RefCell<Vec<oneshot::Sender<()>>>,
    loaded_once: Cell<bool>,
    /// Every finished page load is reported here (used by the sign-in window).
    page_loaded: RefCell<Option<mpsc::UnboundedSender<String>>>,
}

impl Bridge {
    fn on_ipc(&self, body: &str) {
        #[derive(Deserialize)]
        struct Msg {
            id: u64,
            status: u16,
            body: String,
        }
        match serde_json::from_str::<Msg>(body) {
            Ok(m) => {
                if let Some(tx) = self.pending.borrow_mut().remove(&m.id) {
                    let _ = tx.send(FetchResult {
                        status: m.status,
                        body: m.body,
                    });
                }
            }
            Err(e) => log::debug!("ignoring IPC message: {e}"),
        }
    }

    fn on_page_loaded(&self, url: String) {
        log::debug!("page loaded: {}", redact(&url));
        self.loaded_once.set(true);
        for tx in self.load_waiters.borrow_mut().drain(..) {
            let _ = tx.send(());
        }
        if let Some(tx) = &*self.page_loaded.borrow() {
            let _ = tx.unbounded_send(url);
        }
    }
}

/// Strips query strings (login URLs carry long OAuth state) before logging.
pub fn redact(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

fn build_webview(
    bridge: &Rc<Bridge>,
    url: &str,
    window: &mut Window,
    cx: &mut App,
) -> Result<WebView> {
    #[cfg(target_os = "linux")]
    init_gtk()?;
    WEB_CONTEXT.with_borrow_mut(|context| {
        let ipc = bridge.clone();
        let load = bridge.clone();
        let builder = WebViewBuilder::new_with_web_context(context)
            .with_url(url)
            .with_ipc_handler(move |req| ipc.on_ipc(req.body()))
            .with_on_page_load_handler(move |event, url| {
                if matches!(event, PageLoadEvent::Finished) {
                    load.on_page_loaded(url);
                }
            });
        WebView::build(builder, window, cx).map_err(|e| anyhow!("could not create webview: {e}"))
    })
}

fn fetch_script(id: u64, path: &str, json_body: Option<&str>) -> String {
    let url = serde_json::to_string(&format!("{ORIGIN}{path}")).unwrap();
    let extra = match json_body {
        Some(b) => format!(
            "method: 'POST', body: {}, headers: {{ accept: 'application/json', 'content-type': 'application/json' }}",
            serde_json::to_string(b).unwrap()
        ),
        None => "headers: { accept: 'application/json' }".to_string(),
    };
    format!(
        r#"(async () => {{
  let status = 0, body = '';
  try {{
    const r = await fetch({url}, {{ credentials: 'include', cache: 'no-store', {extra} }});
    status = r.status; body = await r.text();
  }} catch (e) {{ body = String(e); }}
  window.ipc.postMessage(JSON.stringify({{ id: {id}, status, body }}));
}})();"#
    )
}

async fn with_timeout<T>(
    rx: oneshot::Receiver<T>,
    timeout: Duration,
    cx: &mut AsyncApp,
) -> Option<T> {
    let timer = cx.background_executor().timer(timeout);
    match future::select(rx, Box::pin(timer)).await {
        Either::Left((Ok(v), _)) => Some(v),
        _ => None,
    }
}

// ------------------------------------------------------------------------------- Session

pub struct Session {
    bridge: Rc<Bridge>,
    webview: Option<Entity<WebView>>,
    error: Option<String>,
}

impl Render for Session {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.webview.clone())
    }
}

impl Session {
    /// Opens the hidden window that hosts the session webview.
    pub fn open(cx: &mut App) -> Result<Entity<Session>> {
        let options = WindowOptions {
            show: false,
            focus: false,
            is_minimizable: false,
            titlebar: Some(TitlebarOptions {
                title: Some("Starlink session".into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(900.), px(700.)),
            ))),
            ..Default::default()
        };
        let mut session = None;
        cx.open_window(options, |window, cx| {
            #[cfg(target_os = "linux")]
            linux_hide(window);

            let bridge = Rc::new(Bridge::default());
            let (webview, error) = match build_webview(&bridge, ANCHOR_URL, window, cx) {
                Ok(wv) => (Some(cx.new(|_| wv)), None),
                Err(e) => (None, Some(e.to_string())),
            };
            let entity = cx.new(|_| Session {
                bridge,
                webview,
                error,
            });
            session = Some(entity.clone());
            entity
        })?;
        let session = session.expect("window builder ran");
        if let Some(err) = session.read(cx).error.clone() {
            bail!(err);
        }
        Ok(session)
    }

    fn current_url(&self, cx: &App) -> String {
        self.webview
            .as_ref()
            .and_then(|wv| wv.read(cx).raw().url().ok())
            .unwrap_or_default()
    }

    /// Loads `url` and waits (up to `timeout`) for the page to finish loading.
    pub async fn navigate(
        this: &Entity<Self>,
        url: &str,
        timeout: Duration,
        cx: &mut AsyncApp,
    ) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        this.update(cx, |s, cx| -> Result<()> {
            let wv = s.webview.clone().ok_or_else(|| anyhow!("no webview"))?;
            s.bridge.load_waiters.borrow_mut().push(tx);
            wv.update(cx, |wv, _| wv.load_url(url));
            Ok(())
        })?;
        if with_timeout(rx, timeout, cx).await.is_none() {
            log::warn!("navigation to {} did not finish in time", redact(url));
        }
        Ok(())
    }

    /// Makes sure the webview has finished its first load and is on starlink.com.
    async fn ensure_on_origin(this: &Entity<Self>, cx: &mut AsyncApp) -> Result<()> {
        if !this.read_with(cx, |s, _| s.bridge.loaded_once.get()) {
            let (tx, rx) = oneshot::channel();
            this.read_with(cx, |s, _| s.bridge.load_waiters.borrow_mut().push(tx));
            with_timeout(rx, Duration::from_secs(30), cx).await;
        }
        let url = this.read_with(cx, |s, cx| s.current_url(cx));
        if !url.starts_with(&format!("{ORIGIN}/")) {
            Self::navigate(this, ANCHOR_URL, Duration::from_secs(30), cx).await?;
        }
        Ok(())
    }

    /// `fetch()`es `path` (relative to https://starlink.com) inside the page, with cookies.
    pub async fn fetch(
        this: &Entity<Self>,
        path: &str,
        timeout: Duration,
        cx: &mut AsyncApp,
    ) -> Result<FetchResult> {
        Self::request(this, path, None, timeout, cx).await
    }

    /// POSTs a JSON body to `path`.
    pub async fn post_json(
        this: &Entity<Self>,
        path: &str,
        body: &str,
        timeout: Duration,
        cx: &mut AsyncApp,
    ) -> Result<FetchResult> {
        Self::request(this, path, Some(body), timeout, cx).await
    }

    async fn request(
        this: &Entity<Self>,
        path: &str,
        json_body: Option<&str>,
        timeout: Duration,
        cx: &mut AsyncApp,
    ) -> Result<FetchResult> {
        Self::ensure_on_origin(this, cx).await?;

        let (tx, rx) = oneshot::channel();
        let id = this.update(cx, |s, cx| -> Result<u64> {
            let wv = s.webview.clone().ok_or_else(|| anyhow!("no webview"))?;
            let id = s.bridge.next_id.get() + 1;
            s.bridge.next_id.set(id);
            s.bridge.pending.borrow_mut().insert(id, tx);
            wv.read(cx)
                .raw()
                .evaluate_script(&fetch_script(id, path, json_body))?;
            Ok(id)
        })?;

        match with_timeout(rx, timeout, cx).await {
            Some(r) => Ok(r),
            None => {
                this.read_with(cx, |s, _| s.bridge.pending.borrow_mut().remove(&id));
                bail!("request timed out: {}", redact(path))
            }
        }
    }

    /// Loads the account page so Starlink's SSO can renew an expired session without user
    /// interaction. Returns `true` if the session works afterwards.
    pub async fn try_silent_renew(this: &Entity<Self>, cx: &mut AsyncApp) -> Result<bool> {
        log::info!("session invalid; trying silent renew via account page");
        Self::navigate(this, ACCOUNT_URL, Duration::from_secs(30), cx).await?;
        let mut ok = false;
        for _ in 0..6 {
            cx.background_executor()
                .timer(Duration::from_millis(2500))
                .await;
            let url = this.read_with(cx, |s, cx| s.current_url(cx));
            if url.contains("/auth/login") {
                break; // needs the user
            }
            if let Ok(r) =
                Self::fetch(this, "/api/auth/auth/user", Duration::from_secs(8), cx).await
                && is_signed_in(&r)
            {
                ok = true;
                break;
            }
        }
        // Park on the lightweight page again so the SPA does not keep running in the background.
        Self::navigate(this, ANCHOR_URL, Duration::from_secs(30), cx).await?;
        Ok(ok)
    }
}

/// `/api/auth/auth/user` answers 200 with a non-JSON body when signed out.
pub fn is_signed_in(r: &FetchResult) -> bool {
    r.is_json_ok() && r.body.contains("\"accountId\"")
}

/// The shared `WebContext` touches WebKit before gpui-webview starts GTK (it only does that when
/// a webview is built), and WebKit panics if GTK isn't running yet. Start it the same way
/// gpui-webview does; it sees GTK is up and just drives its main loop.
#[cfg(target_os = "linux")]
fn init_gtk() -> Result<()> {
    if !gtk::is_initialized_main_thread() {
        // Wry downcasts the default GDK display to X11.
        gtk::gdk::set_allowed_backends("x11");
        gtk::init().map_err(|e| anyhow!("GTK init failed: {e}"))?;
    }
    Ok(())
}

/// GPUI maps every new window on Linux; unmap the session window so it stays invisible.
#[cfg(target_os = "linux")]
fn linux_hide(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let xid = match handle.as_raw() {
        RawWindowHandle::Xcb(h) => h.window.get() as std::ffi::c_ulong,
        RawWindowHandle::Xlib(h) => h.window,
        _ => return, // Wayland: cannot hide; webviews require X11 anyway
    };
    unsafe {
        let display = x11::xlib::XOpenDisplay(std::ptr::null());
        if display.is_null() {
            return;
        }
        x11::xlib::XUnmapWindow(display, xid);
        x11::xlib::XSync(display, 0);
        x11::xlib::XCloseDisplay(display);
    }
}

// -------------------------------------------------------------------------------- SignIn

/// Visible window where the user signs in to starlink.com.
pub struct SignIn {
    webview: Option<Entity<WebView>>,
    error: Option<String>,
    _bridge: Rc<Bridge>,
}

impl Render for SignIn {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .children(self.webview.clone())
            .children(self.error.clone().map(|e| {
                div()
                    .p_4()
                    .child(format!("Could not open the sign-in page: {e}"))
            }))
    }
}

impl SignIn {
    /// Opens the sign-in window. Every finished page load URL is sent to the returned receiver.
    pub fn open(cx: &mut App) -> Result<(WindowHandle<SignIn>, mpsc::UnboundedReceiver<String>)> {
        let (tx, rx) = mpsc::unbounded();
        let bounds = Bounds::centered(None, size(px(1000.), px(820.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Sign in to Starlink".into()),
                ..Default::default()
            }),
            focus: true,
            show: true,
            ..Default::default()
        };
        let handle = cx.open_window(options, |window, cx| {
            let bridge = Rc::new(Bridge::default());
            *bridge.page_loaded.borrow_mut() = Some(tx);
            let (webview, error) = match build_webview(&bridge, ACCOUNT_URL, window, cx) {
                Ok(wv) => (Some(cx.new(|_| wv)), None),
                Err(e) => (None, Some(e.to_string())),
            };
            cx.new(|_| SignIn {
                webview,
                error,
                _bridge: bridge,
            })
        })?;
        cx.activate(true);
        Ok((handle, rx))
    }
}
