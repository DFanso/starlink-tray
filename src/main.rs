// No console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod dashboard;
mod demo;
mod dish;
mod icon;
mod instance;
mod netview;
mod notify;
mod obstruction;
mod pinger;
mod popup;
mod session;
mod settings;
mod sky;
mod skyview;
mod speedtest;
mod starlink;
mod status;
mod tray;
mod usage;

fn main() {
    settings::init_logging();
    // A panic inside a window or webview callback aborts the process, and a tray app has no
    // console for the message: put it in the log.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!(
            "panic: {info}\n{}",
            std::backtrace::Backtrace::force_capture()
        );
        default_hook(info);
    }));
    log::info!(
        "starting {} {}",
        settings::APP_NAME,
        env!("CARGO_PKG_VERSION")
    );

    // Only one tray per user: a second launch asks the running one to show its popup.
    let _instance = if demo::mode().is_some() {
        None
    } else {
        instance::acquire(instance::requested())
    };
    if demo::mode().is_none() && _instance.is_none() {
        log::info!("already running; passed the request to the running instance");
        return;
    }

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
        #[cfg(target_os = "macos")]
        hide_dock_icon();
        app::AppState::start(cx);
    });
}

/// A menu-bar app should not have a Dock icon or app menu.
#[cfg(target_os = "macos")]
fn hide_dock_icon() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    if let Some(mtm) = MainThreadMarker::new() {
        NSApplication::sharedApplication(mtm)
            .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }
}
