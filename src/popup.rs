//! The flyout shown next to the tray / menu-bar icon.

use std::{sync::Arc, time::Instant};

use anyhow::Result;
use chrono::{Local, Utc};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    chart::BarChart,
    h_flex, v_flex,
};
use gpui_kit::*;

use crate::{
    app::{AppState, Health, Status},
    icon::LOGO_48_PNG,
    speedtest::{Phase, fmt_mbps},
    status::{fmt_duration, humanize},
    usage::{Usage, fmt_gb},
};

const WIDTH: f32 = 380.;
const HEIGHT: f32 = 800.;

pub struct Popup {
    state: Entity<AppState>,
    logo: Arc<Image>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone)]
struct Day {
    label: SharedString,
    gb: f64,
    today: bool,
    future: bool,
}

impl Popup {
    pub fn open(state: Entity<AppState>, cx: &mut App) -> Result<AnyWindowHandle> {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(popup_bounds(cx))),
            titlebar: None,
            // On X11 a PopUp is an override-redirect notification window, which a Wayland
            // compositor's XWayland never focuses, so it couldn't be clicked or close on focus
            // loss. A Dialog is managed and floats.
            kind: if cfg!(target_os = "linux") {
                WindowKind::Dialog
            } else {
                WindowKind::PopUp
            },
            // WM_CLASS on X11. Omarchy refuses focus to floating XWayland windows with no class
            // and no title.
            app_id: Some(crate::settings::APP_NAME.to_string()),
            focus: true,
            show: true,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        };
        let (handle, _) = gpui_kit::open_window(options, cx, |window, cx| {
            match crate::demo::mode().as_deref() {
                Some("light") => gpui_kit::component::Theme::change(
                    gpui_kit::component::ThemeMode::Light,
                    Some(window),
                    cx,
                ),
                Some("dark") => gpui_kit::component::Theme::change(
                    gpui_kit::component::ThemeMode::Dark,
                    Some(window),
                    cx,
                ),
                _ => gpui_kit::component::Theme::sync_system_appearance(Some(window), cx),
            }
            cx.new(|cx| Popup::new(state, window, cx))
        })?;
        cx.activate(true);
        Ok(handle)
    }

    fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let demo = crate::demo::mode().is_some();
        let mut subscriptions = vec![cx.observe(&state, |_, _, cx| cx.notify())];
        if demo {
            // Stay open for screenshots.
            return Self {
                state,
                logo: Arc::new(Image::from_bytes(ImageFormat::Png, LOGO_48_PNG.to_vec())),
                _subscriptions: subscriptions,
            };
        }
        subscriptions.extend([
            // Behave like a flyout: close as soon as focus goes elsewhere.
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.close(window, cx);
                }
            }),
            cx.observe_window_appearance(window, |_, window, cx| {
                gpui_kit::component::Theme::sync_system_appearance(Some(window), cx);
            }),
        ]);
        #[cfg(windows)]
        win_focus::watch(window, cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            state,
            logo: Arc::new(Image::from_bytes(ImageFormat::Png, LOGO_48_PNG.to_vec())),
            _subscriptions: subscriptions,
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |s, _| {
            s.popup_closed_at = Some(Instant::now());
            s.popup = None;
        });
        window.remove_window();
    }

    fn days(usage: &Usage) -> Vec<Day> {
        let today = usage.day_index();
        (0..usage.cycle_days())
            .map(|i| Day {
                label: (usage.cycle_start + chrono::Duration::days(i as i64))
                    .format("%-d")
                    .to_string()
                    .into(),
                gb: usage.daily.get(i).copied().unwrap_or(0.0),
                today: i == today,
                future: i > today,
            })
            .collect()
    }
}

/// Bottom-right of the work area on Windows (taskbar), top-right elsewhere (menu bar / panels).
fn popup_bounds(cx: &App) -> Bounds<Pixels> {
    let Some(display) = cx.primary_display() else {
        return Bounds::centered(None, size(px(WIDTH), px(HEIGHT)), cx);
    };
    let area = display.visible_bounds();
    let (inset_top, inset_right) = bar_insets();
    // Content scrolls, so fit short screens (below any top bar).
    let size = size(
        px(WIDTH),
        px(HEIGHT).min(area.size.height - px(24.) - inset_top),
    );
    let margin = px(12.);
    let x = area.origin.x + area.size.width - size.width - margin - inset_right;
    let y = if cfg!(target_os = "windows") {
        area.origin.y + area.size.height - size.height - margin
    } else {
        area.origin.y + margin + inset_top
    };
    Bounds::new(point(x, y), size)
}

/// Space reserved by panels at the top and right of the screen.
///
/// XWayland sets no `_NET_WORKAREA`, so on Linux `visible_bounds()` is the whole screen and the
/// popup would sit under a top bar. Hyprland reports each monitor's reserved area; it is in
/// logical pixels, and X11 windows here are unscaled, so scale it up. Takes the largest across
/// monitors (the popup's display isn't mapped to a Hyprland monitor).
#[cfg(target_os = "linux")]
fn bar_insets() -> (Pixels, Pixels) {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        return (px(0.), px(0.));
    }
    let Ok(out) = std::process::Command::new("hyprctl")
        .args(["monitors", "-j"])
        .output()
    else {
        return (px(0.), px(0.));
    };
    let monitors: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).unwrap_or_default();
    let (mut top, mut right) = (0f64, 0f64);
    for m in &monitors {
        let scale = m["scale"].as_f64().unwrap_or(1.0);
        // [left, top, right, bottom]
        let reserved = |i: usize| m["reserved"][i].as_f64().unwrap_or(0.0) * scale;
        top = top.max(reserved(1));
        right = right.max(reserved(2));
    }
    (px(top.ceil() as f32), px(right.ceil() as f32))
}

#[cfg(not(target_os = "linux"))]
fn bar_insets() -> (Pixels, Pixels) {
    (px(0.), px(0.))
}

/// Small caps section label.
pub(crate) fn section(label: &'static str, color: Hsla) -> Div {
    div()
        .text_xs()
        .font_semibold()
        .text_color(color)
        .child(label)
}

/// A metric: value on top, label below.
pub(crate) fn metric(
    value: impl Into<SharedString>,
    label: &'static str,
    fg: Hsla,
    muted: Hsla,
) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_0p5()
        .child(
            div()
                .text_base()
                .font_semibold()
                .text_color(fg)
                .truncate()
                .child(value.into()),
        )
        .child(div().text_xs().text_color(muted).child(label))
}

impl Render for Popup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let border = theme.border;
        let bg = theme.background;
        let card = theme.secondary;
        let accent = theme.blue;
        let (green, warning, danger) = (theme.success, theme.warning, theme.danger);
        let radius = theme.radius_lg;

        let state = self.state.read(cx);
        let busy = state.busy;
        let data = state.data.clone();
        let status = state.status.clone();
        let updated = if busy {
            Some("Refreshing…".to_string())
        } else {
            state.updated_label()
        };
        let (health, latency) = state.connection();
        let alerts = state.alerts();
        let local = state.local.live().cloned();
        let history = state.local.history.clone().filter(|_| local.is_some());
        let map_image = state.map_image.clone().filter(|_| local.is_some());
        let on_lan = state.on_starlink_lan();
        let dish = data.telemetry.as_ref().and_then(|t| t.dish.clone());
        let router = data.telemetry.as_ref().and_then(|t| t.router.clone());

        // ── Header: logo · nickname / plan · actions
        let title = data
            .service
            .as_ref()
            .and_then(|s| s.nickname.clone())
            .unwrap_or_else(|| "Starlink".to_string());
        let subtitle = match &data.service {
            Some(s) => format!(
                "{} · {}",
                s.plan.clone().unwrap_or_else(|| "Starlink".into()),
                s.state_label()
            ),
            None => "Data usage".to_string(),
        };
        let header = h_flex()
            .gap_3()
            .items_center()
            .child(img(self.logo.clone()).size(px(32.)).rounded_full())
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_base()
                            .font_semibold()
                            .text_color(fg)
                            .truncate()
                            .child(title),
                    )
                    .child(div().text_xs().text_color(muted).child(subtitle)),
            )
            .child(
                Button::new("dashboard")
                    .ghost()
                    .small()
                    .icon(IconName::LayoutDashboard)
                    .tooltip("Open dashboard")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close(window, cx);
                        this.state.update(cx, |s, cx| s.open_dashboard(cx));
                    })),
            )
            .child(
                Button::new("refresh")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .loading(busy)
                    .tooltip("Refresh now")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |s, cx| s.refresh(cx));
                    })),
            )
            .child(
                Button::new("open")
                    .ghost()
                    .small()
                    .icon(IconName::ExternalLink)
                    .tooltip("Open Starlink account")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |s, cx| s.open_account(cx));
                    })),
            );

        // ── Status pill
        let (pill_color, pill_text) = match health {
            Health::Online => (
                green,
                match latency {
                    Some(ms) => format!("Online · {ms:.0} ms"),
                    None => "Online".into(),
                },
            ),
            Health::Degraded => (
                warning,
                if data.outage {
                    "Outage reported".into()
                } else {
                    "Online · needs attention".into()
                },
            ),
            Health::Offline => (
                danger,
                match (&local, dish.as_ref().and_then(|d| d.reported_at)) {
                    (Some(l), _) => format!("Offline · {}", l.outage.clone().unwrap_or_default()),
                    (None, Some(t)) => format!(
                        "Offline · last seen {}",
                        t.with_timezone(&Local).format("%b %-d %H:%M")
                    ),
                    (None, None) => "Offline".into(),
                },
            ),
            Health::Unknown => (muted, "Status unknown".into()),
        };
        let status_row = h_flex()
            .justify_between()
            .items_center()
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .px_2()
                    .py_0p5()
                    .rounded_full()
                    .bg(pill_color.opacity(0.14))
                    .child(div().size(px(7.)).rounded_full().bg(pill_color))
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(pill_color)
                            .child(pill_text),
                    ),
            )
            .children(updated.map(|u| div().text_xs().text_color(muted).child(u)));

        // ── Usage card
        let usage_card = match data.usage.clone() {
            None => v_flex()
                .h(px(260.))
                .items_center()
                .justify_center()
                .rounded(radius)
                .bg(card)
                .text_color(muted)
                .child(if busy { "Loading…" } else { "No data yet" })
                .into_any_element(),
            Some(u) => {
                let now = Utc::now();
                let left = u.days_left_at(now).ceil() as i64;
                let subtitle = match u.limit_gb {
                    Some(limit) => format!("of {} this billing cycle", fmt_gb(limit)),
                    None => "this billing cycle · unlimited".to_string(),
                };
                let days = Self::days(&u);
                let faint = muted.opacity(0.25);
                let past = accent.opacity(0.55);
                let progress = u.cycle_fraction() as f32;

                v_flex()
                    .gap_3()
                    .p_4()
                    .rounded(radius)
                    .bg(card)
                    .child(section("DATA USED", muted))
                    .child(
                        v_flex()
                            .child(
                                div()
                                    .text_3xl()
                                    .font_semibold()
                                    .text_color(fg)
                                    .child(fmt_gb(u.total_gb)),
                            )
                            .child(div().text_xs().text_color(muted).child(subtitle)),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(metric(fmt_gb(u.today_gb()), "Today (UTC)", fg, muted))
                            .child(metric(
                                fmt_gb(u.avg_per_day_at(now)),
                                "Avg / day",
                                fg,
                                muted,
                            ))
                            .child(metric(fmt_gb(u.projected_gb()), "Projected", fg, muted)),
                    )
                    .child(
                        div().h(px(110.)).w_full().child(
                            BarChart::new(days)
                                .id("daily-usage")
                                .appear(false)
                                .band(|d: &Day| d.label.clone())
                                .value(|d: &Day| d.gb)
                                .fill(move |d: &Day, _, _, _| {
                                    if d.today {
                                        accent
                                    } else if d.future {
                                        faint
                                    } else {
                                        past
                                    }
                                })
                                .tooltip_value(|_, v| fmt_gb(v).into())
                                .band_tick_count(6)
                                .grid(false)
                                .padding_inner(0.25)
                                .corner_radii(Corners {
                                    top_left: px(2.),
                                    top_right: px(2.),
                                    bottom_left: px(0.),
                                    bottom_right: px(0.),
                                }),
                        ),
                    )
                    // Billing-cycle progress
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div().h(px(4.)).w_full().rounded_full().bg(faint).child(
                                    div()
                                        .h_full()
                                        .w(relative(progress))
                                        .rounded_full()
                                        .bg(accent),
                                ),
                            )
                            .child(
                                h_flex()
                                    .justify_between()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(
                                        u.cycle_start
                                            .with_timezone(&Local)
                                            .format("%b %-d")
                                            .to_string(),
                                    )
                                    .child(if left == 1 {
                                        "1 day left".to_string()
                                    } else {
                                        format!("{left} days left")
                                    })
                                    .child(
                                        u.cycle_end
                                            .with_timezone(&Local)
                                            .format("%b %-d")
                                            .to_string(),
                                    ),
                            ),
                    )
                    .into_any_element()
            }
        };

        // ── Dish card: live from the dish when on its network, else the account's telemetry.
        let opt = |v: Option<String>| v.unwrap_or_else(|| "–".into());
        let clients = opt(router
            .as_ref()
            .and_then(|r| r.clients)
            .map(|c| c.to_string()));
        let view = match (&local, &dish) {
            (Some(l), _) => Some(DishView {
                age: "live".into(),
                software: Some(l.software.clone()),
                latency: opt(l.latency_ms.map(|v| format!("{v:.0} ms"))),
                ping_drop: format!("{:.1}%", l.ping_drop * 100.0),
                obstructed: format!("{:.2}%", l.fraction_obstructed * 100.0),
                uptime: fmt_duration(l.uptime_s),
                throughput: format!("↓{:.1} ↑{:.1}", l.down_mbps, l.up_mbps),
            }),
            (None, Some(d)) => Some(DishView {
                age: d
                    .reported_at
                    .map(|t| fmt_age(Utc::now() - t))
                    .unwrap_or_default(),
                software: d.software.clone(),
                latency: opt(d.latency_ms.map(|v| format!("{v:.0} ms"))),
                ping_drop: opt(d.ping_drop.map(|v| format!("{:.1}%", v * 100.0))),
                obstructed: opt(d.obstruction_pct.map(|v| format!("{v:.3}%"))),
                uptime: opt(d.uptime_s.map(fmt_duration)),
                throughput: match (d.downlink_mbps, d.uplink_mbps) {
                    (Some(dn), Some(up)) => format!("↓{dn:.1} ↑{up:.1}"),
                    _ => "–".into(),
                },
            }),
            (None, None) => None,
        };
        let dish_card = view.map(|v| {
            let live = local.is_some();
            v_flex()
                .gap_3()
                .p_4()
                .rounded(radius)
                .bg(card)
                .child(
                    h_flex()
                        .justify_between()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(section("DISH", muted))
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .items_center()
                                        .text_xs()
                                        .text_color(if live { green } else { muted })
                                        .children(
                                            live.then(|| {
                                                div().size(px(6.)).rounded_full().bg(green)
                                            }),
                                        )
                                        .child(v.age),
                                ),
                        )
                        .children(
                            v.software
                                .map(|v| div().text_xs().text_color(muted).child(v)),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(metric(v.latency, "Latency", fg, muted))
                        .child(metric(v.ping_drop, "Ping drop", fg, muted))
                        .child(metric(v.obstructed, "Obstructed", fg, muted)),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(metric(v.uptime, "Uptime", fg, muted))
                        .child(metric(v.throughput, "Mbps now", fg, muted))
                        .child(metric(clients.clone(), "Wi-Fi clients", fg, muted)),
                )
                .children(history.as_ref().map(|h| {
                    let down_max = h.down_mbps.iter().copied().fold(0.0f32, f32::max);
                    let lat: Vec<f32> = h.latency_ms.iter().copied().filter(|x| *x > 0.0).collect();
                    let lat_max = lat.iter().copied().fold(0.0f32, f32::max);
                    let lat_avg = if lat.is_empty() {
                        0.0
                    } else {
                        lat.iter().sum::<f32>() / lat.len() as f32
                    };
                    let drops = h.ping_drop.iter().filter(|x| **x > 0.0).count();
                    let last_outage = h
                        .outages
                        .last()
                        .filter(|o| Utc::now() - o.start < chrono::Duration::hours(6))
                        .map(|o| {
                            format!(
                                "Last outage {}: {} for {}",
                                o.start.with_timezone(&Local).format("%H:%M"),
                                o.cause.to_lowercase(),
                                fmt_secs(o.duration_s)
                            )
                        });
                    v_flex()
                        .gap_2()
                        .child(spark_row(
                            "Download, 15 min",
                            format!("peak {:.0} Mbps", down_max),
                            bucket(&h.down_mbps, 75, Agg::Max),
                            accent,
                            fg,
                            muted,
                        ))
                        .child(spark_row(
                            "Latency",
                            format!("avg {lat_avg:.0} · max {lat_max:.0} ms"),
                            bucket(&h.latency_ms, 75, Agg::Max),
                            warning,
                            fg,
                            muted,
                        ))
                        .child(div().text_xs().text_color(muted).child(
                            match (drops, last_outage) {
                                (_, Some(o)) => o,
                                (0, None) => "No dropped pings in the last 15 min".to_string(),
                                (n, None) => {
                                    format!("Dropped pings in {n} of the last 900 seconds")
                                }
                            },
                        ))
                }))
        });

        // ── Obstruction map (local only)
        let map_card = map_image.zip(local.as_ref()).map(|(image, l)| {
            let size = px(112.);
            h_flex()
                .gap_4()
                .p_4()
                .rounded(radius)
                .bg(card)
                .items_center()
                .child(
                    v_flex()
                        .items_center()
                        .gap_1()
                        .child(div().text_xs().text_color(muted).child("N"))
                        .child(
                            div()
                                .size(size)
                                .rounded_full()
                                .border_1()
                                .border_color(muted.opacity(0.4))
                                .bg(muted.opacity(0.08))
                                .child(img(image).size(size).rounded_full()),
                        ),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(section("OBSTRUCTIONS", muted))
                        .child(
                            div()
                                .text_base()
                                .font_semibold()
                                .text_color(fg)
                                .child(format!("{:.2}% of sky", l.fraction_obstructed * 100.0)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(if l.currently_obstructed {
                                    danger
                                } else {
                                    muted
                                })
                                .child(if l.currently_obstructed {
                                    "Obstructed right now"
                                } else {
                                    "Clear right now"
                                }),
                        )
                        .child(div().text_xs().text_color(muted).child(format!(
                            "Facing {} · tilt {:.0}°",
                            compass(l.boresight_az),
                            90.0 - l.boresight_el
                        )))
                        .child(
                            h_flex()
                                .gap_3()
                                .text_xs()
                                .text_color(muted)
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .items_center()
                                        .child(div().size(px(8.)).rounded_full().bg(rgb(0x3884ff)))
                                        .child("clear"),
                                )
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .items_center()
                                        .child(div().size(px(8.)).rounded_full().bg(rgb(0xef4444)))
                                        .child("blocked"),
                                ),
                        ),
                )
        });

        // ── Speed test
        let speed_run = state.speed_run.as_ref().map(|r| r.snapshot());
        let speed_error = state.speed_error.clone();
        let last_speed = data.speedtest.clone();
        let speed_card = {
            let action = if speed_run.is_some() {
                Button::new("speed-stop")
                    .outline()
                    .small()
                    .label("Stop")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |s, _| s.stop_speedtest())
                    }))
            } else {
                Button::new("speed-run")
                    .outline()
                    .small()
                    .label(if last_speed.is_some() {
                        "Run again"
                    } else {
                        "Run"
                    })
                    .tooltip(if on_lan {
                        "Starlink's own test, run by the router"
                    } else {
                        "Test this computer's connection via Cloudflare"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |s, cx| s.start_speedtest(false, cx))
                    }))
            };
            let this_pc = (on_lan && speed_run.is_none()).then(|| {
                Button::new("speed-pc")
                    .ghost()
                    .small()
                    .label("This PC")
                    .tooltip("Test this computer's connection (Wi-Fi included) via Cloudflare")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |s, cx| s.start_speedtest(true, cx))
                    }))
            });
            let body = match (&speed_run, &last_speed) {
                (Some(p), _) => {
                    let pending = |v: Option<String>| v.unwrap_or_else(|| "…".into());
                    let (big, unit) = match p.phase {
                        Phase::Ping => ("…".to_string(), "Measuring ping"),
                        Phase::Download => (fmt_mbps(p.mbps), "Downloading"),
                        Phase::Upload => (fmt_mbps(p.mbps), "Uploading"),
                    };
                    v_flex()
                        .gap_3()
                        .child(
                            h_flex()
                                .items_baseline()
                                .gap_2()
                                .child(div().text_2xl().font_semibold().text_color(fg).child(big))
                                .child(div().text_xs().text_color(muted).child(unit)),
                        )
                        .child(
                            div()
                                .h(px(4.))
                                .w_full()
                                .rounded_full()
                                .bg(muted.opacity(0.25))
                                .child(div().h_full().w(relative(p.fraction)).rounded_full().bg(accent)),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(metric(pending(p.ping_ms.map(|v| format!("{v:.0} ms"))), "Ping", fg, muted))
                                .child(metric(pending(p.down_mbps.map(fmt_mbps)), "Download", fg, muted))
                                .child(metric("…", "Upload", fg, muted)),
                        )
                        .into_any_element()
                }
                (None, Some(r)) => {
                    let router = r.server.as_deref() == Some("Starlink router");
                    let mut info = Vec::new();
                    if router {
                        info.push("Starlink router".to_string());
                    } else {
                        info.push(format!("Jitter {:.0} ms", r.jitter_ms));
                        info.extend(r.server.as_ref().map(|s| format!("this PC via Cloudflare {s}")));
                    }
                    info.extend(r.bytes.map(|b| format!("used {}", fmt_bytes(b))));
                    info.push(if r.at.date_naive() == Local::now().date_naive() {
                        r.at.format("%H:%M").to_string()
                    } else {
                        r.at.format("%b %-d %H:%M").to_string()
                    });
                    v_flex()
                        .gap_2()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(metric(fmt_mbps(r.down_mbps), "Download", fg, muted))
                                .child(metric(fmt_mbps(r.up_mbps), "Upload", fg, muted))
                                .child(metric(format!("{:.0} ms", r.ping_ms), "Ping", fg, muted)),
                        )
                        .child(div().text_xs().text_color(muted).child(info.join(" · ")))
                        .into_any_element()
                }
                (None, None) => div()
                    .text_xs()
                    .text_color(muted)
                    .child(if on_lan {
                        "Run uses Starlink's own test on the router (the Starlink link itself). This PC tests this computer via Cloudflare. Each uses a few hundred MB of data."
                    } else {
                        "Tests this computer's connection against Cloudflare. Uses a few hundred MB of data."
                    })
                    .into_any_element(),
            };
            v_flex()
                .gap_3()
                .p_4()
                .rounded(radius)
                .bg(card)
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(section("SPEED TEST", muted))
                        .child(h_flex().gap_1().children(this_pc).child(action)),
                )
                .child(body)
                .children(speed_error.filter(|_| speed_run.is_none()).map(|e| {
                    div()
                        .text_xs()
                        .text_color(danger)
                        .child(format!("Speed test failed: {e}"))
                }))
        };

        // ── Alerts
        let alert_rows: Vec<_> = data
            .outage
            .then(|| "Starlink reports an outage in your area".to_string())
            .into_iter()
            .chain(alerts.iter().map(|a| humanize(a)))
            .map(|text| {
                h_flex()
                    .gap_2()
                    .items_center()
                    .px_3()
                    .py_2()
                    .rounded(radius)
                    .bg(warning.opacity(0.12))
                    .text_xs()
                    .text_color(warning)
                    .child(Icon::new(IconName::TriangleAlert).xsmall())
                    .child(text)
            })
            .collect();

        // ── Footer: sign-in / errors
        let footer = match &status {
            Status::Ok => None,
            Status::SignInRequired => Some(
                h_flex()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .rounded(radius)
                    .bg(warning.opacity(0.12))
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .text_sm()
                            .text_color(warning)
                            .child(Icon::new(IconName::TriangleAlert).small())
                            .child("Sign-in required"),
                    )
                    .child(
                        Button::new("sign-in")
                            .primary()
                            .small()
                            .label("Sign in")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close(window, cx);
                                this.state.update(cx, |s, cx| s.open_sign_in(cx));
                            })),
                    )
                    .into_any_element(),
            ),
            Status::Error(e) => Some(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("Couldn't refresh: {e}"))
                    .into_any_element(),
            ),
        };

        v_flex()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .border_1()
            .border_color(border)
            .rounded(radius)
            .overflow_hidden()
            .child(
                v_flex()
                    .id("popup-body")
                    .size_full()
                    .overflow_y_scroll()
                    .p_4()
                    .gap_3()
                    .child(header)
                    .child(status_row)
                    .child(usage_card)
                    .children(dish_card)
                    .children(map_card)
                    .children(alert_rows)
                    .child(speed_card)
                    .children(footer),
            )
    }
}

/// GPUI activates new windows with `SetActiveWindow`, which does not make a window opened by a
/// background (tray) app the foreground window, so Windows never reports it losing focus.
/// Bring the popup to the foreground and close it once anything else takes the foreground.
#[cfg(windows)]
mod win_focus {
    use std::time::Duration;

    use gpui_kit::*;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow},
    };

    use super::Popup;

    fn hwnd(window: &Window) -> Option<HWND> {
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as _)),
            _ => None,
        }
    }

    pub fn watch(window: &mut Window, cx: &mut Context<Popup>) {
        let Some(hwnd) = hwnd(window) else { return };
        cx.spawn_in(window, async move |this, cx| {
            // Let the window finish showing, then take the foreground (allowed right after the
            // user clicked our tray icon).
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
            let initial = unsafe {
                let _ = SetForegroundWindow(hwnd);
                GetForegroundWindow()
            };
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let current = unsafe { GetForegroundWindow() };
                if current != initial && current != hwnd {
                    let _ = this.update_in(cx, |this, window, cx| this.close(window, cx));
                    break;
                }
            }
        })
        .detach();
    }
}

/// "412 MB", "1.2 GB".
pub(crate) fn fmt_bytes(b: u64) -> String {
    if b >= 1_000_000_000 {
        format!("{:.1} GB", b as f64 / 1e9)
    } else {
        format!("{} MB", b / 1_000_000)
    }
}

/// "12 s ago", "4 min ago", "3 h ago".
pub(crate) fn fmt_age(age: chrono::TimeDelta) -> String {
    let s = age.num_seconds().max(0);
    match s {
        0..60 => format!("{s} s ago"),
        60..3600 => format!("{} min ago", s / 60),
        _ => format!("{} h ago", s / 3600),
    }
}

struct DishView {
    age: String,
    software: Option<String>,
    latency: String,
    ping_drop: String,
    obstructed: String,
    uptime: String,
    throughput: String,
}

#[derive(Clone, Copy)]
pub(crate) enum Agg {
    Max,
}

/// Downsamples `v` to at most `n` buckets.
pub(crate) fn bucket(v: &[f32], n: usize, agg: Agg) -> Vec<f32> {
    if v.is_empty() {
        return Vec::new();
    }
    let size = v.len().div_ceil(n);
    v.chunks(size)
        .map(|c| match agg {
            Agg::Max => c.iter().copied().fold(0.0, f32::max),
        })
        .collect()
}

/// Label + summary on one line, a bar sparkline below.
pub(crate) fn spark_row(
    label: &'static str,
    summary: String,
    values: Vec<f32>,
    color: Hsla,
    fg: Hsla,
    muted: Hsla,
) -> Div {
    let max = values
        .iter()
        .copied()
        .fold(0.0f32, f32::max)
        .max(f32::EPSILON);
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .justify_between()
                .text_xs()
                .child(div().text_color(muted).child(label))
                .child(div().text_color(fg).child(summary)),
        )
        .child(
            h_flex()
                .h(px(28.))
                .items_end()
                .gap(px(1.))
                .children(values.into_iter().map(move |v| {
                    div()
                        .flex_1()
                        .h(relative((v / max).max(0.03)))
                        .rounded_t(px(1.))
                        .bg(color.opacity(0.85))
                })),
        )
}

/// "N", "NE", ... for an azimuth in degrees (0 = north, clockwise).
pub(crate) fn compass(az: f64) -> &'static str {
    const DIRS: [&str; 8] = [
        "north",
        "north-east",
        "east",
        "south-east",
        "south",
        "south-west",
        "west",
        "north-west",
    ];
    DIRS[(((az.rem_euclid(360.0) + 22.5) / 45.0) as usize) % 8]
}

/// "4 s", "2 min", "3 h".
pub(crate) fn fmt_secs(s: f64) -> String {
    match s {
        s if s < 60.0 => format!("{s:.0} s"),
        s if s < 3600.0 => format!("{:.0} min", s / 60.0),
        s => format!("{:.0} h", s / 3600.0),
    }
}
