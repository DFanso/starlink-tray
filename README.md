# starlink-tray

A small tray (Windows / Linux) and menu-bar (macOS) widget that shows your **Starlink data
usage for the current billing cycle** without opening starlink.com, plus a dashboard with live
dish stats from the dish's local API, per-hop packet-loss diagnostics and a sky view of the
satellites overhead.

Built with Rust, [GPUI](https://gpui.rs) via [GPUI Kit](https://github.com/longbridge/gpui-kit),
[`gpui-webview`](https://crates.io/crates/gpui-webview) (wry) and
[`tray-icon`](https://crates.io/crates/tray-icon).

<p align="center">
  <img src="docs/popup-dark.png" width="340" alt="Popup in dark mode: data used this cycle, daily chart and dish status">
  &nbsp;
  <img src="docs/popup-light.png" width="340" alt="Popup in light mode">
</p>
<p align="center">
  <img src="docs/dashboard-overview.png" width="49%" alt="Dashboard overview: live throughput, latency, obstruction map and outages">
  <img src="docs/dashboard-sky.png" width="49%" alt="Sky tab: Starlink satellites above the dish and the connected one">
  <img src="docs/dashboard-network.png" width="49%" alt="Network tab: where packet loss happens, per hop">
  <img src="docs/dashboard-usage.png" width="49%" alt="Usage tab: data used this cycle and speed tests">
</p>
<p align="center"><sub>Demo data (<code>STARLINK_TRAY_DEMO=dark</code> / <code>light</code>, add
<code>--dashboard</code> for the dashboard)</sub></p>

- Tray icon is the Starlink logo with a status dot: orange when sign-in is needed or the dish
  reports alerts / an outage, red when the dish is offline. **Show GB on tray icon** in the menu
  swaps it for the GB used this cycle (macOS / Linux show the usage as text next to the icon).
- Click the icon (or **Show usage** in its menu) for a flyout with:
  - data used this cycle, today, daily average, projection, a per-day chart and cycle progress;
  - dish status: online / offline, latency, ping drop, obstruction, uptime, current throughput,
    Wi-Fi clients and software version;
  - active dish / router alerts and Starlink outages;
  - service-line nickname, plan and subscription state;
  - a speed test (ping, jitter, download, upload) against Cloudflare's speed-test servers, also
    in the tray menu. It runs 4 parallel streams for 8 s each way and shows how much data it used
    (typically a few hundred MB).
- On the Starlink network the flyout reads the dish's local API (`192.168.100.1:9200`) directly:
  live throughput, latency, ping drop and obstruction every second, sparklines of the last
  15 minutes and the dish's obstruction map. Elsewhere it falls back to the account website's
  telemetry. On the Starlink network the speed test runs on the Starlink router itself (it
  measures the Starlink link, not your Wi-Fi); **This PC** tests this computer against Cloudflare.
- **Open dashboard** (flyout header, tray menu, or `starlink-tray --dashboard`) opens a window
  with four tabs:
  - **Overview**: live throughput and latency charts, obstruction map, dish details and the
    outages the dish recorded.
  - **Network**: "where it breaks": pings the router, the dish, Starlink's gateway (PoP) and
    1.1.1.1 so each lost second is blamed on your LAN, the router–dish link, the satellite link or
    the internet; a hop table; and loss by second within Starlink's 15 s scheduling slot, with
    20 ms probe bursts around each reschedule (:12, :27, :42, :57).
  - **Sky**: every Starlink satellite above the dish, propagated with SGP4 from SpaceX's
    orbit data (via Celestrak, cached for 4 hours), with the obstruction map underneath, a
    handover countdown and the satellites the dish can use. Hover a satellite for its name and path; lines show where each usable satellite is heading
    over the next minute. The
    connected satellite is identified by matching the arc the dish paints into its obstruction
    map during a slot; a dish with a complete map paints nothing new, so the tab offers
    **Find connected satellite**, which resets the dish's obstruction map (the same as in the
    Starlink app) to make that work. Needs the
    dish's location from your account; it never leaves your computer.
  - **Usage**: the cycle's usage, a per-day chart, and speed tests with their history.
- Desktop notifications (toggle in the tray menu) when Starlink has been down for 15 s or more
  and when it comes back, for new dish alerts, and at 80 % / 100 % of the data cap on plans
  that have one.
- **Export CSV** on the Overview tab saves the dish's last 15 minutes, one row per second, to
  your Downloads folder.
- Refreshes every 15 minutes (configurable), when the flyout opens, and on demand.
- Only one instance runs; launching it again opens the flyout (or, with `--dashboard`, the
  dashboard, and with `--sign-in` the sign-in window) of the running one.

## How it gets the data

Starlink has no public usage API. The account website loads its data from these endpoints,
authenticated with httpOnly session cookies from its web sign-in:

- usage: `/api/telemetryagg/v1/data-usage/account/{account}/service-line/{line}/annotated`
- service line (nickname, plan, devices): `/api/webagg/v2/accounts/service-line/{line}`
- dish / router telemetry: `POST /api/device-data/cache/v1/telemetry/external`
- outages: `/api/webagg/v1/public/outages`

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
- **macOS**: nothing extra. To get a menu-bar app instead of a bare binary, run
  `scripts/bundle-macos.sh` after the build. It writes `target/release/Starlink Tray.app` (no Dock
  icon) and a zip of it. Move the app to `/Applications` or `~/Applications`. A downloaded zip
  isn't notarized, so clear the quarantine flag once:
  `xattr -dr com.apple.quarantine "/Applications/Starlink Tray.app"`. On first launch, allow
  **Local Network** access when macOS asks. Without it the dish's live stats and the router ping
  don't work (System Settings → Privacy & Security → Local Network).
- **Linux**: X11 or XWayland (WebKitGTK can only embed in X11 windows) and these packages
  (Ubuntu 24.04 names):

  ```sh
  sudo apt install gcc g++ clang libfontconfig-dev libwayland-dev libwebkit2gtk-4.1-dev \
    libxkbcommon-x11-dev libx11-xcb-dev libssl-dev libzstd-dev libasound2-dev libgtk-3-dev \
    libayatana-appindicator3-dev libxdo-dev libvulkan1
  ```

  GNOME needs the AppIndicator extension to show tray icons. AppIndicator icons can't receive
  clicks, so use **Show usage** in the icon's menu.

CI builds the Linux binary on a self-hosted runner (labels `self-hosted, Linux, starlink-tray`)
on every push; it's available as a workflow artifact. The macOS app is built on a self-hosted
macOS runner (labels `self-hosted, macOS, X64`) as one universal binary (Intel and Apple silicon),
bundled into `Starlink-Tray-macos-universal.zip`. Windows builds run on GitHub-hosted runners when
the repository variable `HOSTED_RUNNERS` is `true`. Pushing a `v*` tag attaches the binaries to a
GitHub release.

## Files

| Platform | Data directory |
| --- | --- |
| Windows | `%LOCALAPPDATA%\starlink-tray` |
| macOS | `~/Library/Application Support/starlink-tray` |
| Linux | `~/.local/share/starlink-tray` |

- `settings.json`: `refresh_minutes` (default 15), `service_line` (optional override),
  `icon_shows_usage`
- `last-snapshot.json`: last result, shown immediately on start-up
- `log.txt`: log
- `webview/`: the browser profile holding the Starlink session (delete it to sign out)

**Start at login** in the tray menu registers the app with the OS (Run key / LaunchAgent /
XDG autostart).

## Notes

- `STARLINK_TRAY_DEMO=1` (or `light` / `dark`) opens the popup (or with `--dashboard` the
  dashboard; `STARLINK_TRAY_TAB=sky` picks the tab) with made-up data, without signing in
  or talking to a dish (the sky view still downloads orbit data); it's what the screenshots above
  use.
- Usage is bucketed by UTC day, like on starlink.com.
- On macOS the app switches itself to an accessory app, so it has no Dock icon. The menu-bar icon
  is a template image (it follows the bar's colour) except while a status dot is showing, when it's
  drawn in colour so the orange / red dot stays visible.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
