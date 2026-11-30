// No console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod icon;
mod popup;
mod session;
mod settings;
mod starlink;
mod status;
mod tray;
mod usage;

fn main() {
    settings::init_logging();
    log::info!("starting {} {}", settings::APP_NAME, env!("CARGO_PKG_VERSION"));

    // gpui-webview: WebView2 does not render inside DirectComposition windows.
    #[cfg(windows)]
    unsafe {
        std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "true");
    }

    // WebKitGTK only embeds into X11 windows, so use XWayland in a Wayland session.
    #[cfg(target_os = "linux")]
    let app = gpui_kit::platform::linux(gpui_kit::WindowingModes::X11);
    #[cfg(not(target_os = "linux"))]
    let app = gpui_kit::application();

    app.with_assets(gpui_kit::assets::Assets).run(|cx| {
        gpui_kit::init(cx);
        app::AppState::start(cx);
    });
}
