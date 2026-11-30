//! The flyout shown next to the tray / menu-bar icon.

use std::time::Instant;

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
    app::{AppState, Status},
    usage::{Usage, fmt_gb},
};

const WIDTH: f32 = 360.;
const HEIGHT: f32 = 392.;

pub struct Popup {
    state: Entity<AppState>,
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
            kind: WindowKind::PopUp,
            focus: true,
            show: true,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        };
        let (handle, _) = gpui_kit::open_window(options, cx, |window, cx| {
            gpui_kit::component::Theme::sync_system_appearance(Some(window), cx);
            cx.new(|cx| Popup::new(state, window, cx))
        })?;
        cx.activate(true);
        Ok(handle)
    }

    fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&state, |_, _, cx| cx.notify()),
            // Behave like a flyout: close as soon as focus goes elsewhere.
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.close(window, cx);
                }
            }),
            cx.observe_window_appearance(window, |_, window, cx| {
                gpui_kit::component::Theme::sync_system_appearance(Some(window), cx);
            }),
        ];
        #[cfg(windows)]
        win_focus::watch(window, cx);
        Self { state, _subscriptions: subscriptions }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |s, _| s.popup_closed_at = Some(Instant::now()));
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
    let size = size(px(WIDTH), px(HEIGHT));
    let Some(display) = cx.primary_display() else {
        return Bounds::centered(None, size, cx);
    };
    let area = display.visible_bounds();
    let margin = px(12.);
    let x = area.origin.x + area.size.width - size.width - margin;
    let y = if cfg!(target_os = "windows") {
        area.origin.y + area.size.height - size.height - margin
    } else {
        area.origin.y + margin
    };
    Bounds::new(point(x, y), size)
}

impl Render for Popup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (fg, muted, border, bg) = (theme.foreground, theme.muted_foreground, theme.border, theme.background);
        let (accent, warning) = (theme.blue, theme.warning);
        let state = self.state.read(cx);
        let busy = state.busy;
        let usage = state.usage.clone();
        let status = state.status.clone();

        let updated = match (&usage, busy) {
            (_, true) => "Refreshing…".to_string(),
            (Some(u), false) => format!("Updated {}", u.fetched_at.format("%H:%M")),
            (None, false) => String::new(),
        };

        let header = h_flex()
            .justify_between()
            .items_center()
            .child(div().text_xs().font_semibold().text_color(muted).child("STARLINK · DATA USAGE"))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(div().text_xs().text_color(muted).child(updated))
                    .child(
                        Button::new("refresh")
                            .ghost()
                            .xsmall()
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
                            .xsmall()
                            .icon(IconName::ExternalLink)
                            .tooltip("Open Starlink account")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.state.update(cx, |s, cx| s.open_account(cx));
                            })),
                    ),
            );

        let status_row = match &status {
            Status::Ok => None,
            Status::SignInRequired => Some(
                h_flex()
                    .gap_2()
                    .items_center()
                    .justify_between()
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
                                window.remove_window();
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

        let body = match usage {
            None => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_color(muted)
                .child(if busy { "Loading…" } else { "No data yet" })
                .into_any_element(),
            Some(u) => {
                let now = Utc::now();
                let left = u.days_left_at(now).ceil() as i64;
                let subtitle = match u.limit_gb {
                    Some(limit) => format!("of {} used this billing cycle", fmt_gb(limit)),
                    None => "used this billing cycle · unlimited plan".to_string(),
                };
                let stat = |value: String, label: &'static str| {
                    v_flex()
                        .flex_1()
                        .gap_0p5()
                        .child(div().text_lg().font_semibold().text_color(fg).child(value))
                        .child(div().text_xs().text_color(muted).child(label))
                };
                let days = Self::days(&u);
                let faint = muted.opacity(0.25);
                let past = accent.opacity(0.6);

                v_flex()
                    .flex_1()
                    .gap_3()
                    .child(
                        v_flex()
                            .child(div().text_3xl().font_semibold().text_color(fg).child(fmt_gb(u.total_gb)))
                            .child(div().text_sm().text_color(muted).child(subtitle)),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(stat(fmt_gb(u.today_gb()), "Today (UTC)"))
                            .child(stat(fmt_gb(u.avg_per_day_at(now)), "Avg / day"))
                            .child(stat(fmt_gb(u.projected_gb()), "Projected")),
                    )
                    .child(
                        div().h(px(120.)).w_full().child(
                            BarChart::new(days)
                                .id("daily-usage")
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
                    .child(
                        h_flex()
                            .justify_between()
                            .text_xs()
                            .text_color(muted)
                            .child(u.cycle_start.with_timezone(&Local).format("%b %-d").to_string())
                            .child(if left == 1 { "1 day left".to_string() } else { format!("{left} days left") })
                            .child(u.cycle_end.with_timezone(&Local).format("%b %-d").to_string()),
                    )
                    .into_any_element()
            }
        };

        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .bg(bg)
            .text_color(fg)
            .border_1()
            .border_color(border)
            .rounded(cx.theme().radius_lg)
            .child(header)
            .child(body)
            .children(status_row)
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
            cx.background_executor().timer(Duration::from_millis(50)).await;
            let initial = unsafe {
                let _ = SetForegroundWindow(hwnd);
                GetForegroundWindow()
            };
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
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
