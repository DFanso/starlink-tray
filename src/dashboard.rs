//! The dashboard window: everything the popup shows, larger, plus history, network diagnostics
//! and the sky view.

use std::sync::Arc;

use anyhow::Result;
use chrono::{Local, Utc};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    chart::{AreaChart, BarChart, LineChart},
    h_flex,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::*;

use crate::{
    app::{AppState, Health},
    icon::LOGO_48_PNG,
    popup::{Agg, bucket, compass, fmt_bytes, fmt_secs, section},
    speedtest::{Phase, fmt_mbps},
    status::fmt_duration,
    usage::fmt_gb,
};

const TABS: [&str; 4] = ["Overview", "Network", "Sky", "Usage"];
const SKY_TAB: usize = 2;

pub struct Dashboard {
    state: Entity<AppState>,
    tab: usize,
    /// The window has focus: animate the Sky tab at full rate only then.
    focused: bool,
    logo: Arc<Image>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone)]
struct Point {
    label: SharedString,
    /// Clock time of the sample, for the hover tooltip.
    at: SharedString,
    value: f64,
}

#[derive(Clone)]
struct DayBar {
    label: SharedString,
    /// e.g. "Sat 29 Nov", for the hover tooltip.
    date: SharedString,
    gb: f64,
    today: bool,
    future: bool,
}

/// Theme colours used throughout.
#[derive(Clone, Copy)]
pub(crate) struct Palette {
    pub fg: Hsla,
    pub muted: Hsla,
    pub card: Hsla,
    pub accent: Hsla,
    pub green: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
    pub radius: Pixels,
}

impl Dashboard {
    pub fn open(state: Entity<AppState>, cx: &mut App) -> Result<AnyWindowHandle> {
        let size = size(px(1120.), px(800.));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
            titlebar: Some(TitlebarOptions {
                title: Some("Starlink".into()),
                ..Default::default()
            }),
            focus: true,
            show: true,
            window_min_size: Some(gpui_kit::size(px(760.), px(560.))),
            ..Default::default()
        };
        let (handle, _) = gpui_kit::open_window(options, cx, |window, cx| {
            crate::demo::apply_theme(window, cx);
            cx.new(|cx| Dashboard::new(state, window, cx))
        })?;
        cx.activate(true);
        Ok(handle)
    }

    fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&state, |_, _, cx| cx.notify()),
            cx.observe_window_appearance(window, |_, window, cx| {
                gpui_kit::component::Theme::sync_system_appearance(Some(window), cx);
            }),
            cx.on_release({
                let state = state.clone();
                move |_, cx| state.update(cx, |s, _| s.dashboard = None)
            }),
        ];
        // Keep relative times ("12 s ago") current, and animate the Sky tab at ~20 fps (satellites
        // glide, the handover bar sweeps, hover labels follow the pointer).
        cx.spawn(async move |this, cx| {
            let mut tick = 0u32;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
                tick = tick.wrapping_add(1);
                let alive = this.update(cx, |this, cx| {
                    let sky_rate = if this.focused { 1 } else { 5 };
                    if (this.tab == SKY_TAB && tick.is_multiple_of(sky_rate))
                        || tick.is_multiple_of(20)
                    {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            state,
            // Starting tab by name (handy for screenshots): STARLINK_TRAY_TAB=network
            tab: std::env::var("STARLINK_TRAY_TAB")
                .ok()
                .and_then(|t| TABS.iter().position(|x| x.eq_ignore_ascii_case(&t)))
                .unwrap_or(0),
            logo: Arc::new(Image::from_bytes(ImageFormat::Png, LOGO_48_PNG.to_vec())),
            focused: true,
            _subscriptions: subscriptions,
        }
    }
}

pub(crate) fn card(p: Palette) -> Div {
    v_flex()
        .gap_3()
        .p_4()
        .rounded(p.radius)
        .bg(p.card)
        .min_w_0()
}

/// A big number tile.
fn tile(
    value: impl Into<SharedString>,
    label: &'static str,
    sub: Option<String>,
    p: Palette,
) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        .p_4()
        .rounded(p.radius)
        .bg(p.card)
        .child(div().text_xs().text_color(p.muted).child(label))
        .child(
            div()
                .text_2xl()
                .font_semibold()
                .text_color(p.fg)
                .truncate()
                .child(value.into()),
        )
        .children(sub.map(|s| div().text_xs().text_color(p.muted).truncate().child(s)))
}

/// A number inside a card.
fn stat(value: impl Into<SharedString>, label: &'static str, p: Palette) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        .px_3()
        .py_2()
        .rounded(p.radius)
        .bg(p.muted.opacity(0.08))
        .child(div().text_xs().text_color(p.muted).child(label))
        .child(
            div()
                .text_xl()
                .font_semibold()
                .text_color(p.fg)
                .truncate()
                .child(value.into()),
        )
}

/// Label: value row for detail lists.
pub(crate) fn row(label: &'static str, value: impl Into<SharedString>, p: Palette) -> Div {
    h_flex()
        .justify_between()
        .gap_4()
        .py_1()
        .text_sm()
        .min_w_0()
        .child(div().flex_none().text_color(p.muted).child(label))
        .child(
            div()
                .min_w_0()
                .text_color(p.fg)
                .truncate()
                .child(value.into()),
        )
}

/// Time-series points for the last 15 minutes, bucketed, labelled with minutes ago.
fn series(v: &[f32], buckets: usize) -> Vec<Point> {
    let values = bucket(v, buckets, Agg::Max);
    let n = values.len();
    let secs_per = if n == 0 {
        0.0
    } else {
        v.len() as f64 / n as f64
    };
    values
        .into_iter()
        .enumerate()
        .map(|(i, value)| {
            let secs_ago = (n - i) as f64 * secs_per;
            let ago = (secs_ago / 60.0).round() as i64;
            let at = chrono::Local::now() - chrono::Duration::seconds(secs_ago as i64);
            Point {
                at: at.format("%H:%M:%S").to_string().into(),
                label: if ago == 0 {
                    "now".into()
                } else {
                    format!("-{ago}m").into()
                },
                value: value as f64,
            }
        })
        .collect()
}

impl Render for Dashboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.focused = window.is_window_active();
        let theme = cx.theme();
        let p = Palette {
            fg: theme.foreground,
            muted: theme.muted_foreground,
            card: theme.secondary,
            accent: theme.blue,
            green: theme.success,
            warning: theme.warning,
            danger: theme.danger,
            radius: theme.radius_lg,
        };
        let bg = theme.background;
        let border = theme.border;

        let state = self.state.read(cx);
        let (health, latency) = state.connection();
        let busy = state.busy;
        let updated = state.updated_label();
        let data = &state.data;
        let title = data
            .service
            .as_ref()
            .and_then(|s| s.nickname.clone())
            .unwrap_or_else(|| "Starlink".into());
        let subtitle = match &data.service {
            Some(s) => format!(
                "{} · {}",
                s.plan.clone().unwrap_or_else(|| "Starlink".into()),
                s.state_label()
            ),
            None => "Starlink".into(),
        };
        let (pill_color, pill_text) = match health {
            Health::Online => (
                p.green,
                latency
                    .map(|ms| format!("Online · {ms:.0} ms"))
                    .unwrap_or("Online".into()),
            ),
            Health::Degraded => (p.warning, "Online · needs attention".to_string()),
            Health::Offline => (
                p.danger,
                state
                    .local
                    .live()
                    .and_then(|l| l.outage.clone())
                    .map(|o| format!("Offline · {o}"))
                    .unwrap_or("Offline".into()),
            ),
            Health::Unknown => (p.muted, "Status unknown".to_string()),
        };

        let header = h_flex()
            .gap_3()
            .items_center()
            .px_6()
            .py_4()
            .border_b_1()
            .border_color(border)
            .child(img(self.logo.clone()).size(px(36.)).rounded_full())
            .child(
                v_flex()
                    .min_w_0()
                    .child(
                        div()
                            .text_lg()
                            .font_semibold()
                            .text_color(p.fg)
                            .child(title),
                    )
                    .child(div().text_xs().text_color(p.muted).child(subtitle)),
            )
            .child(
                h_flex()
                    .ml_4()
                    .gap_1p5()
                    .items_center()
                    .px_2p5()
                    .py_1()
                    .rounded_full()
                    .bg(pill_color.opacity(0.14))
                    .child(div().size(px(7.)).rounded_full().bg(pill_color))
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(pill_color)
                            .child(pill_text),
                    ),
            )
            .child(div().flex_1())
            .children(updated.map(|u| div().text_xs().text_color(p.muted).child(u)))
            .child(
                Button::new("dash-refresh")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .loading(busy)
                    .tooltip("Refresh now")
                    .on_click(
                        cx.listener(|this, _, _, cx| this.state.update(cx, |s, cx| s.refresh(cx))),
                    ),
            )
            .child(
                Button::new("dash-open")
                    .ghost()
                    .small()
                    .icon(IconName::ExternalLink)
                    .tooltip("Open starlink.com")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |s, cx| s.open_account(cx))
                    })),
            );

        let tabs = TabBar::new("dash-tabs")
            .underline()
            .px_6()
            .selected_index(self.tab)
            .children(TABS.iter().map(|t| Tab::new().label(*t)))
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                this.tab = *ix;
                cx.notify();
            }));

        let body = match self.tab {
            0 => self.overview(p, cx).into_any_element(),
            1 => {
                let state = self.state.read(cx);
                let (hops, bursts) = state
                    .pinger
                    .as_ref()
                    .map(|pg| (pg.snapshot(), pg.bursts()))
                    .unwrap_or_default();
                let history = state
                    .local
                    .history
                    .as_ref()
                    .filter(|_| state.local.live().is_some());
                crate::netview::network(p, &hops, &bursts, history, Utc::now().timestamp())
                    .into_any_element()
            }
            SKY_TAB => {
                let state = self.state.read(cx);
                let live = state.local.live();
                let has_location = state
                    .data
                    .service
                    .as_ref()
                    .is_some_and(|s| s.location.is_some());
                let map = state
                    .map_image
                    .clone()
                    .zip(live.and(state.local.map.as_ref()).map(|m| m.max_theta_deg));
                let reset = live.is_some().then(|| {
                    Button::new("sky-reset-map")
                        .primary()
                        .small()
                        .label("Find connected satellite")
                        .loading(state.map_reset_busy)
                        .tooltip("Resets the dish's obstruction map (like Reset obstruction map in the Starlink app); it rebuilds over a few hours")
                        .on_click(cx.listener(|this, _, _, cx| this.state.update(cx, |s, cx| s.reset_obstruction_map(cx))))
                        .into_any_element()
                });
                let note = state.map_reset_note.clone();
                crate::skyview::sky_tab(
                    p,
                    state.sky.as_ref().map(|t| t.sky()),
                    has_location,
                    live,
                    map,
                    reset,
                    note,
                )
                .into_any_element()
            }
            _ => self.usage(p, cx).into_any_element(),
        };

        v_flex()
            .size_full()
            .bg(bg)
            .text_color(p.fg)
            .child(header)
            .child(tabs)
            .child(
                div()
                    .id("dash-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_6()
                    .child(body),
            )
    }
}

impl Dashboard {
    fn overview(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let local = state.local.live().cloned();
        let history = state.local.history.clone().filter(|_| local.is_some());
        let cloud = state.data.telemetry.as_ref().and_then(|t| t.dish.clone());
        let router = state.data.telemetry.as_ref().and_then(|t| t.router.clone());
        let alerts = state.alerts();

        let Some(l) = local else {
            // Not on the Starlink network: show what the account API knows.
            let mut c = card(p).child(section("DISH", p.muted)).child(
                div().text_sm().text_color(p.muted).child(
                    "The dish isn't reachable from this computer (it's only reachable on the Starlink network), so these \
                     values come from your Starlink account and lag by about 45 s.",
                ),
            );
            if let Some(d) = cloud {
                c = c
                    .child(row(
                        "Latency",
                        d.latency_ms
                            .map(|v| format!("{v:.0} ms"))
                            .unwrap_or("–".into()),
                        p,
                    ))
                    .child(row(
                        "Ping drop",
                        d.ping_drop
                            .map(|v| format!("{:.1}%", v * 100.0))
                            .unwrap_or("–".into()),
                        p,
                    ))
                    .child(row(
                        "Throughput",
                        match (d.downlink_mbps, d.uplink_mbps) {
                            (Some(a), Some(b)) => format!("↓{a:.1} ↑{b:.1} Mbps"),
                            _ => "–".into(),
                        },
                        p,
                    ))
                    .child(row(
                        "Uptime",
                        d.uptime_s.map(fmt_duration).unwrap_or("–".into()),
                        p,
                    ))
                    .child(row("Software", d.software.unwrap_or_default(), p));
            }
            return v_flex().gap_4().child(c);
        };

        let power_now = history.as_ref().and_then(|h| h.power_w.last().copied());
        let tiles = h_flex()
            .gap_3()
            .child(tile(
                fmt_mbps(l.down_mbps),
                "DOWNLOAD NOW",
                Some(format!("↑ {} up", fmt_mbps(l.up_mbps))),
                p,
            ))
            .child(tile(
                l.latency_ms
                    .map(|v| format!("{v:.0} ms"))
                    .unwrap_or("–".into()),
                "LATENCY",
                Some("to Starlink PoP".into()),
                p,
            ))
            .child(tile(
                format!("{:.1}%", l.ping_drop * 100.0),
                "PING DROP",
                Some("last second".into()),
                p,
            ))
            .child(tile(
                format!("{:.2}%", l.fraction_obstructed * 100.0),
                "OBSTRUCTED",
                Some(if l.currently_obstructed {
                    "obstructed now".into()
                } else {
                    "clear now".into()
                }),
                p,
            ))
            .child(tile(
                fmt_duration(l.uptime_s),
                "UPTIME",
                power_now.map(|w| format!("{w:.0} W draw")),
                p,
            ));

        let charts = history.as_ref().map(|h| {
            let down = series(&h.down_mbps, 180);
            let up = series(&h.up_mbps, 180);
            let lat = series(&h.latency_ms, 180);
            let peak_down = h.down_mbps.iter().copied().fold(0.0f32, f32::max);
            let peak_up = h.up_mbps.iter().copied().fold(0.0f32, f32::max);
            let lat_ok: Vec<f32> = h.latency_ms.iter().copied().filter(|x| *x > 0.0).collect();
            let mut sorted = lat_ok.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let pct = |q: f64| {
                sorted
                    .get(((sorted.len() as f64 - 1.0) * q).round() as usize)
                    .copied()
                    .unwrap_or(0.0)
            };
            let drops = h.ping_drop.iter().filter(|x| **x > 0.0).count();
            let accent = p.accent;
            let warning = p.warning;
            h_flex()
                .gap_3()
                .items_start()
                .child(
                    card(p)
                        .flex_1()
                        .child(
                            h_flex()
                                .justify_between()
                                .child(section("THROUGHPUT · 15 MIN", p.muted))
                                .child(div().text_xs().text_color(p.muted).child(format!(
                                    "peak ↓{} ↑{}",
                                    fmt_mbps(peak_down as f64),
                                    fmt_mbps(peak_up as f64)
                                ))),
                        )
                        .child(
                            div().h(px(150.)).child(
                                AreaChart::new(down)
                                    .id("dash-down")
                                    .appear(false)
                                    .name("Download")
                                    .tooltip_title(|d: &Point| d.at.clone())
                                    .tooltip_value(|_: &Point, _, v| format!("{v:.1} Mbps").into())
                                    .x(|d: &Point| d.label.clone())
                                    .y(|d: &Point| d.value)
                                    .stroke(accent)
                                    .fill(accent.opacity(0.25))
                                    .linear()
                                    .tick_margin(30),
                            ),
                        )
                        .child(div().text_xs().text_color(p.muted).child("Upload"))
                        .child(
                            div().h(px(60.)).child(
                                AreaChart::new(up)
                                    .id("dash-up")
                                    .appear(false)
                                    .name("Upload")
                                    .tooltip_title(|d: &Point| d.at.clone())
                                    .tooltip_value(|_: &Point, _, v| format!("{v:.1} Mbps").into())
                                    .x(|d: &Point| d.label.clone())
                                    .y(|d: &Point| d.value)
                                    .stroke(p.green)
                                    .fill(p.green.opacity(0.2))
                                    .linear()
                                    .tick_margin(30),
                            ),
                        ),
                )
                .child(
                    card(p)
                        .flex_1()
                        .child(
                            h_flex()
                                .justify_between()
                                .child(section("LATENCY TO POP · 15 MIN", p.muted))
                                .child(div().text_xs().text_color(p.muted).child(format!(
                                    "p50 {:.0} · p95 {:.0} · max {:.0} ms",
                                    pct(0.5),
                                    pct(0.95),
                                    pct(1.0)
                                ))),
                        )
                        .child(
                            div().h(px(150.)).child(
                                LineChart::new(lat)
                                    .id("dash-lat")
                                    .appear(false)
                                    .name("Latency (worst)")
                                    .tooltip_title(|d: &Point| d.at.clone())
                                    .tooltip_value(|_: &Point, v| format!("{v:.0} ms").into())
                                    .x(|d: &Point| d.label.clone())
                                    .y(|d: &Point| d.value)
                                    .stroke(warning)
                                    .linear()
                                    .tick_margin(30),
                            ),
                        )
                        .child(div().text_xs().text_color(p.muted).child(if drops == 0 {
                            "No dropped pings in the last 15 minutes".to_string()
                        } else {
                            format!(
                                "Dropped pings in {drops} of the last {} seconds",
                                h.ping_drop.len()
                            )
                        })),
                )
        });

        // Obstruction map, large.
        let map = state.map_image.clone().map(|image| {
            let size = px(240.);
            card(p)
                .child(section("OBSTRUCTION MAP", p.muted))
                .child(
                    h_flex()
                        .gap_6()
                        .items_center()
                        .min_w_0()
                        .child(
                            v_flex()
                                .flex_none()
                                .items_center()
                                .gap_1()
                                .child(div().text_xs().text_color(p.muted).child("N"))
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_1()
                                        .child(div().text_xs().text_color(p.muted).child("W"))
                                        .child(
                                            div()
                                                .size(size)
                                                .rounded_full()
                                                .border_1()
                                                .border_color(p.muted.opacity(0.4))
                                                .bg(p.muted.opacity(0.08))
                                                .child(img(image).size(size).rounded_full()),
                                        )
                                        .child(div().text_xs().text_color(p.muted).child("E")),
                                )
                                .child(div().text_xs().text_color(p.muted).child("S")),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .gap_1()
                                .child(row("Sky obstructed", format!("{:.2}%", l.fraction_obstructed * 100.0), p))
                                .child(row("Right now", if l.currently_obstructed { "obstructed" } else { "clear" }, p))
                                .child(row(
                                    "Facing",
                                    format!("{} ({:.0}°)", compass(l.boresight_az), l.boresight_az.rem_euclid(360.0)),
                                    p,
                                ))
                                .child(row("Tilt", format!("{:.0}° from vertical", 90.0 - l.boresight_el), p))
                                .child(
                                    div()
                                        .pt_2()
                                        .text_xs()
                                        .text_color(p.muted)
                                        .child("Blue: sky the dish has seen clearly. Red: blocked. The map fills in as satellites pass."),
                                ),
                        ),
                )
        });

        let export_note = self.state.read(cx).export_note.clone();
        let details = card(p)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(section("DISH", p.muted))
                    .child(
                        Button::new("dash-export")
                            .ghost()
                            .small()
                            .label("Export CSV")
                            .tooltip("Save the last 15 minutes (one row per second) to Downloads")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.update(cx, |s, cx| s.export_history(cx))
                            })),
                    ),
            )
            .children(export_note.map(|r| {
                let (text, color) = match r {
                    Ok(path) => (format!("Saved {}", path.display()), p.muted),
                    Err(e) => (format!("Export failed: {e}"), p.danger),
                };
                div().text_xs().text_color(color).truncate().child(text)
            }))
            .child(row("Hardware", l.hardware.clone(), p))
            .child(row("Software", l.software.clone(), p))
            .child(row(
                "Signal",
                if l.snr_ok { "above noise floor" } else { "low" },
                p,
            ))
            .child(row(
                "GPS",
                if l.gps_valid {
                    format!("valid · {} satellites", l.gps_sats)
                } else {
                    "no fix".into()
                },
                p,
            ))
            .child(row(
                "Ethernet",
                if l.eth_speed_mbps > 0 {
                    format!("{} Mbps", l.eth_speed_mbps)
                } else {
                    "–".into()
                },
                p,
            ))
            .child(row(
                "Wi-Fi clients",
                router
                    .as_ref()
                    .and_then(|r| r.clients)
                    .map(|c| c.to_string())
                    .unwrap_or("–".into()),
                p,
            ))
            .child(row(
                "Alerts",
                if alerts.is_empty() {
                    "none".into()
                } else {
                    alerts.join(", ")
                },
                p,
            ));

        let outages = history.as_ref().map(|h| {
            let mut list = card(p).child(section("RECENT OUTAGES (REPORTED BY THE DISH)", p.muted));
            if h.outages.is_empty() {
                list = list.child(div().text_sm().text_color(p.muted).child("None"));
            }
            for o in h.outages.iter().rev().take(12) {
                let local = o.start.with_timezone(&Local);
                let when = if local.date_naive() == Local::now().date_naive() {
                    local.format("%H:%M:%S").to_string()
                } else {
                    local.format("%b %-d %H:%M").to_string()
                };
                list = list.child(
                    h_flex()
                        .gap_4()
                        .text_sm()
                        .child(div().w(px(110.)).text_color(p.muted).child(when))
                        .child(div().flex_1().text_color(p.fg).child(o.cause.clone()))
                        .child(div().text_color(p.muted).child(fmt_secs(o.duration_s))),
                );
            }
            list
        });

        v_flex().gap_4().child(tiles).children(charts).child(
            h_flex()
                .gap_3()
                .items_start()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_3()
                        .children(map)
                        .child(details),
                )
                .child(v_flex().flex_1().min_w_0().gap_3().children(outages)),
        )
    }

    fn usage(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let usage = state.data.usage.clone();
        let speed_run = state.speed_run.as_ref().map(|r| r.snapshot());
        let speed_error = state.speed_error.clone();
        let history = state.data.speed_history.clone();
        let on_lan = state.on_starlink_lan();

        let usage_card = usage.map(|u| {
            let today = u.day_index();
            let days: Vec<DayBar> = (0..u.cycle_days())
                .map(|i| DayBar {
                    label: (u.cycle_start + chrono::Duration::days(i as i64))
                        .format("%-d")
                        .to_string()
                        .into(),
                    date: (u.cycle_start + chrono::Duration::days(i as i64))
                        .format("%a %-d %b")
                        .to_string()
                        .into(),
                    gb: u.daily.get(i).copied().unwrap_or(0.0),
                    today: i == today,
                    future: i > today,
                })
                .collect();
            let (accent, past, faint) = (p.accent, p.accent.opacity(0.55), p.muted.opacity(0.2));
            card(p)
                .child(
                    h_flex()
                        .justify_between()
                        .child(section("DATA USED THIS CYCLE", p.muted))
                        .child(div().text_xs().text_color(p.muted).child(format!(
                            "{} – {}",
                            u.cycle_start.with_timezone(&Local).format("%b %-d"),
                            u.cycle_end.with_timezone(&Local).format("%b %-d")
                        ))),
                )
                .child(
                    h_flex()
                        .gap_3()
                        .child(stat(fmt_gb(u.total_gb), "TOTAL", p))
                        .child(stat(fmt_gb(u.today_gb()), "TODAY (UTC)", p))
                        .child(stat(
                            fmt_gb(u.avg_per_day_at(Utc::now())),
                            "AVERAGE / DAY",
                            p,
                        ))
                        .child(stat(fmt_gb(u.projected_gb()), "PROJECTED", p))
                        .child(stat(format!("{:.0}", u.days_left().ceil()), "DAYS LEFT", p)),
                )
                .child(
                    div().h(px(220.)).child(
                        BarChart::new(days)
                            .id("dash-daily")
                            .appear(false)
                            .name("Data used")
                            .tooltip_title(|d: &DayBar| {
                                if d.today {
                                    format!("{} (today, so far)", d.date).into()
                                } else {
                                    d.date.clone()
                                }
                            })
                            .tooltip_value(|d: &DayBar, v| {
                                if d.future {
                                    "—".into()
                                } else {
                                    crate::usage::fmt_gb(v).into()
                                }
                            })
                            .band(|d: &DayBar| d.label.clone())
                            .value(|d: &DayBar| d.gb)
                            .fill(move |d: &DayBar, _, _, _| {
                                if d.today {
                                    accent
                                } else if d.future {
                                    faint
                                } else {
                                    past
                                }
                            }),
                    ),
                )
        });

        // Speed test: controls, live progress and history.
        let running = speed_run.is_some();
        let controls = h_flex()
            .gap_2()
            .children((!running).then(|| {
                Button::new("dash-speed")
                    .primary()
                    .small()
                    .label(if on_lan {
                        "Run Starlink speed test"
                    } else {
                        "Run speed test"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |s, cx| s.start_speedtest(false, cx))
                    }))
            }))
            .children((!running && on_lan).then(|| {
                Button::new("dash-speed-pc")
                    .outline()
                    .small()
                    .label("Test this PC")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |s, cx| s.start_speedtest(true, cx))
                    }))
            }))
            .children(running.then(|| {
                Button::new("dash-speed-stop")
                    .outline()
                    .small()
                    .label("Stop")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.update(cx, |s, _| s.stop_speedtest())
                    }))
            }));
        let progress = speed_run.map(|r| {
            let label = match r.phase {
                Phase::Ping => "Measuring ping…".to_string(),
                Phase::Download => format!("Downloading · {}", fmt_mbps(r.mbps)),
                Phase::Upload => format!("Uploading · {}", fmt_mbps(r.mbps)),
            };
            v_flex()
                .gap_2()
                .child(
                    div()
                        .text_xl()
                        .font_semibold()
                        .text_color(p.fg)
                        .child(label),
                )
                .child(
                    div()
                        .h(px(6.))
                        .w_full()
                        .rounded_full()
                        .bg(p.muted.opacity(0.25))
                        .child(
                            div()
                                .h_full()
                                .w(relative(r.fraction))
                                .rounded_full()
                                .bg(p.accent),
                        ),
                )
        });
        let mut table = v_flex().gap_1();
        if history.is_empty() {
            table = table.child(
                div()
                    .text_sm()
                    .text_color(p.muted)
                    .child("No speed tests yet."),
            );
        } else {
            table = table.child(
                h_flex()
                    .gap_4()
                    .text_xs()
                    .text_color(p.muted)
                    .child(div().w(px(130.)).child("When"))
                    .child(div().w(px(110.)).child("Download"))
                    .child(div().w(px(110.)).child("Upload"))
                    .child(div().w(px(70.)).child("Ping"))
                    .child(div().flex_1().child("Source")),
            );
            for r in history.iter().rev().take(20) {
                let source = match r.server.as_deref() {
                    Some("Starlink router") => "Starlink router".to_string(),
                    Some(colo) => format!("this PC · Cloudflare {colo}"),
                    None => "this PC".into(),
                };
                let used = r
                    .bytes
                    .map(|b| format!(" · {}", fmt_bytes(b)))
                    .unwrap_or_default();
                table = table.child(
                    h_flex()
                        .gap_4()
                        .text_sm()
                        .child(
                            div()
                                .w(px(130.))
                                .text_color(p.muted)
                                .child(r.at.format("%b %-d %H:%M").to_string()),
                        )
                        .child(
                            div()
                                .w(px(110.))
                                .text_color(p.fg)
                                .child(fmt_mbps(r.down_mbps)),
                        )
                        .child(
                            div()
                                .w(px(110.))
                                .text_color(p.fg)
                                .child(fmt_mbps(r.up_mbps)),
                        )
                        .child(
                            div()
                                .w(px(70.))
                                .text_color(p.fg)
                                .child(format!("{:.0} ms", r.ping_ms)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_color(p.muted)
                                .truncate()
                                .child(format!("{source}{used}")),
                        ),
                );
            }
        }
        let speed_card = card(p)
            .child(h_flex().justify_between().items_center().child(section("SPEED TEST", p.muted)).child(controls))
            .child(div().text_xs().text_color(p.muted).child(if on_lan {
                "The Starlink test runs on the router and measures the Starlink link itself. \"Test this PC\" measures this \
                 computer's connection (including Wi-Fi) against Cloudflare. Each uses a few hundred MB."
            } else {
                "Measures this computer's connection against Cloudflare. Uses a few hundred MB."
            }))
            .children(progress)
            .children(speed_error.filter(|_| !running).map(|e| div().text_sm().text_color(p.danger).child(e)))
            .child(table);

        v_flex().gap_4().children(usage_card).child(speed_card)
    }
}
