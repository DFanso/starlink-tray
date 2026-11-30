# starlink-tray

A small tray (Windows / Linux) and menu-bar (macOS) widget that shows your **Starlink data
usage for the current billing cycle** without opening starlink.com.

Built with Rust, [GPUI](https://gpui.rs) via [GPUI Kit](https://github.com/longbridge/gpui-kit),
[`gpui-webview`](https://crates.io/crates/gpui-webview) (wry) and
[`tray-icon`](https://crates.io/crates/tray-icon).

- Tray icon shows the GB used this cycle, plus a thin bar showing how far through the cycle you are
  (macOS shows the usage as text next to the menu-bar icon).
- Click the icon (or **Show usage** in its menu) for a flyout with today's usage, the daily
  average, a projection for the cycle and a per-day chart.
- Refreshes every 15 minutes (configurable), and on demand.

## How it gets the data

Starlink has no public usage API. The account website loads usage from
`/api/telemetryagg/v1/data-usage/account/{account}/service-line/{line}/annotated`, authenticated
with httpOnly session cookies from its web sign-in.

So the app keeps a real system webview (WebView2 / WKWebView / WebKitGTK) with its own persistent
profile in a hidden window, and runs `fetch()` inside it. The first time you start it, or whenever
the session expires and can't be renewed silently, a **Sign in to Starlink** window opens. Log in
there once and the app takes it from there. Your password is never seen or stored by the app; only
the webview's own cookie store is kept, in the data directory below.

Account and service-line IDs are detected automatically (the first service line on the account is
used unless you set one in `settings.json`).

## Build

```sh
cargo build --release
```

Requirements:

- **Windows**: the WebView2 runtime (preinstalled on Windows 11).
- **macOS**: nothing extra.
- **Linux**: X11 or XWayland (WebKitGTK can only embed in X11 windows) and these packages
  (Ubuntu 24.04 names):

  ```sh
  sudo apt install gcc g++ clang libfontconfig-dev libwayland-dev libwebkit2gtk-4.1-dev \
    libxkbcommon-x11-dev libx11-xcb-dev libssl-dev libzstd-dev libasound2-dev libgtk-3-dev \
    libayatana-appindicator3-dev libxdo-dev libvulkan1
  ```

  GNOME needs the AppIndicator extension to show tray icons. AppIndicator icons can't receive
  clicks, so use **Show usage** in the icon's menu.

CI builds Windows, macOS and Linux binaries on every push. They're available as workflow
artifacts.

## Files

| Platform | Data directory |
| --- | --- |
| Windows | `%LOCALAPPDATA%\starlink-tray` |
| macOS | `~/Library/Application Support/starlink-tray` |
| Linux | `~/.local/share/starlink-tray` |

- `settings.json`: `refresh_minutes` (default 15), `service_line` (optional override)
- `last-usage.json`: last result, shown immediately on start-up
- `log.txt`: log
- `webview/`: the browser profile holding the Starlink session (delete it to sign out)

**Start at login** in the tray menu registers the app with the OS (Run key / LaunchAgent /
XDG autostart).

## Notes

- Usage is bucketed by UTC day, like on starlink.com.
- On macOS, running the bare binary shows a Dock icon. Bundle it with `LSUIElement` set to hide
  that.
