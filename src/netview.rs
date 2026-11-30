//! Dashboard "Network" tab: where packets are lost (LAN, satellite link or internet), and how
//! loss and latency behave around Starlink's satellite reschedules.

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::*;

use crate::{
    dashboard::{Palette, card},
    dish,
    pinger::{
        BURST_FROM_MS, BURST_STEP_MS, BURST_TO_MS, Blame, Burst, Hop, HopData, blame, loss_by_slot,
        slot_offset, summarize,
    },
    popup::section,
};

const WINDOW_S: i64 = 900;

fn blame_color(b: Blame) -> Hsla {
    match b {
        Blame::Lan => rgb(0xeab308).into(),
        Blame::Dish => rgb(0xef4444).into(),
        Blame::Satellite => rgb(0x2dd4bf).into(),
        Blame::Internet => rgb(0xa855f7).into(),
    }
}

fn pct(v: f64) -> String {
    if v == 0.0 {
        "no loss".into()
    } else if v < 0.001 {
        format!("{:.2}% loss", v * 100.0)
    } else {
        format!("{:.1}% loss", v * 100.0)
    }
}

pub(crate) fn network(
    p: Palette,
    hops: &[HopData],
    bursts: &[Burst],
    history: Option<&dish::History>,
    now: i64,
) -> Div {
    if hops.iter().all(|h| h.secs.is_empty()) {
        return v_flex().child(
            card(p).child(section("NETWORK", p.muted)).child(
                div()
                    .text_sm()
                    .text_color(p.muted)
                    .child("Collecting pings… the first results appear within a few seconds."),
            ),
        );
    }
    let blames = blame(hops, now, WINDOW_S);
    v_flex()
        .gap_4()
        .child(path_card(p, hops, &blames, now))
        .child(strip_card(p, &blames, now))
        .child(hops_card(p, hops, now))
        .child(handover_card(p, hops, bursts, history, now))
}

// ── Where it breaks

fn path_card(p: Palette, hops: &[HopData], blames: &[(i64, Blame)], now: i64) -> Div {
    let get = |hop: Hop| hops.iter().find(|h| h.hop == hop);
    let sum = |hop: Hop| {
        get(hop)
            .map(|h| summarize(&h.secs, now, WINDOW_S))
            .unwrap_or_default()
    };
    let (router, dish_s, pop, net) = (
        sum(Hop::Router),
        sum(Hop::Dish),
        sum(Hop::Pop),
        sum(Hop::Internet),
    );

    // Segment colour: red if it was the first failing segment in the last minute, amber in the
    // last 15 minutes, green otherwise; grey without data.
    let seg = [Blame::Lan, Blame::Dish, Blame::Satellite, Blame::Internet];
    let has_data = [router.sent > 0, dish_s.sent > 0, pop.sent > 0, net.sent > 0];
    let colors: Vec<Hsla> = seg
        .iter()
        .zip(has_data)
        .map(|(b, data)| {
            let recent = blames.iter().any(|(t, x)| x == b && now - t < 60);
            let any = blames.iter().any(|(_, x)| x == b);
            if !data {
                p.muted.opacity(0.4)
            } else if recent {
                p.danger
            } else if any {
                p.warning
            } else {
                p.green
            }
        })
        .collect();
    let down_now = seg
        .iter()
        .zip(&colors)
        .find(|(_, c)| **c == p.danger)
        .map(|(b, _)| b.label());

    let xs = [0.06f32, 0.29, 0.49, 0.75, 0.94];
    let base_y = 0.74f32;
    let node_labels = ["this computer", "router", "dish", "Starlink PoP", "1.1.1.1"];
    let seg_labels = [
        format!("{:.0} ms · {}", router.p50_ms, pct(router.loss())),
        format!("{:.0} ms · {}", dish_s.p50_ms, pct(dish_s.loss())),
        if pop.answered() {
            format!("PoP {:.0} ms · {}", pop.p50_ms, pct(pop.loss()))
        } else {
            "PoP doesn't answer pings".into()
        },
        format!(
            "+{:.0} ms · {}",
            (net.p50_ms - pop.p50_ms).max(0.0),
            pct(net.loss())
        ),
    ];
    let node_ring = p.fg;
    let card_bg = p.card;
    let colors_paint = colors.clone();

    let diagram = div()
        .relative()
        .h(px(200.))
        .w_full()
        .child(
            canvas(
                |_, _, _| (),
                move |b, _, window, _| {
                    let at = |x: f32, y: f32| {
                        point(
                            b.origin.x + b.size.width * x,
                            b.origin.y + b.size.height * y,
                        )
                    };
                    for i in 0..4 {
                        let (a, c) = (at(xs[i], base_y), at(xs[i + 1], base_y));
                        let mut path = PathBuilder::stroke(px(if i == 2 { 4. } else { 3. }));
                        path.move_to(a);
                        if i == 2 {
                            // Up to the satellite and back down.
                            path.curve_to(c, at((xs[2] + xs[3]) / 2.0, -0.12));
                        } else {
                            path.line_to(c);
                        }
                        if let Ok(path) = path.build() {
                            window.paint_path(path, colors_paint[i]);
                        }
                    }
                    // Satellite at the top of the arc (apex of the quadratic curve).
                    let apex = at((xs[2] + xs[3]) / 2.0, (2.0 * base_y - 0.24) / 4.0);
                    window.paint_quad(
                        fill(Bounds::centered_at(apex, size(px(14.), px(14.))), card_bg)
                            .corner_radii(px(3.))
                            .border_widths(px(2.))
                            .border_color(colors_paint[2]),
                    );
                    for &x in &xs {
                        window.paint_quad(
                            fill(
                                Bounds::centered_at(at(x, base_y), size(px(14.), px(14.))),
                                card_bg,
                            )
                            .corner_radii(px(7.))
                            .border_widths(px(2.))
                            .border_color(node_ring),
                        );
                    }
                },
            )
            .absolute()
            .size_full(),
        )
        .children(node_labels.iter().enumerate().map(|(i, label)| {
            div()
                .absolute()
                .left(relative(xs[i] - 0.08))
                .w(relative(0.16))
                .top(relative(base_y + 0.08))
                .text_center()
                .text_sm()
                .text_color(p.muted)
                .child(*label)
        }))
        .children(seg_labels.into_iter().enumerate().map(|(i, label)| {
            let mid = (xs[i] + xs[i + 1]) / 2.0;
            let top = if i == 2 { base_y - 0.30 } else { base_y - 0.22 };
            div()
                .absolute()
                .left(relative(mid - 0.11))
                .w(relative(0.22))
                .top(relative(top))
                .text_center()
                .text_xs()
                .text_color(if colors[i] == p.green {
                    p.fg
                } else {
                    colors[i]
                })
                .child(label)
        }))
        .child(
            div()
                .absolute()
                .left(relative((xs[2] + xs[3]) / 2.0 - 0.1))
                .w(relative(0.2))
                .top(px(0.))
                .text_center()
                .text_xs()
                .text_color(p.muted)
                .child("satellite"),
        );

    card(p)
        .child(
            h_flex()
                .justify_between()
                .child(section("WHERE IT BREAKS · 15 MIN", p.muted))
                .child(match down_now {
                    Some(label) => div()
                        .text_xs()
                        .text_color(p.danger)
                        .child(format!("losing packets now: {label}")),
                    None => div()
                        .text_xs()
                        .text_color(p.green)
                        .child("no loss in the last minute"),
                }),
        )
        .child(diagram)
}

// ── First failing segment, one mark per lost second

fn strip_card(p: Palette, blames: &[(i64, Blame)], now: i64) -> Div {
    let marks: Vec<(f32, Hsla)> = blames
        .iter()
        .map(|(t, b)| (1.0 - (now - t) as f32 / WINDOW_S as f32, blame_color(*b)))
        .collect();
    let base = p.muted.opacity(0.25);
    let strip = canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            let mid = b.origin.y + b.size.height / 2.0;
            window.paint_quad(fill(
                Bounds::new(point(b.origin.x, mid), size(b.size.width, px(1.))),
                base,
            ));
            let w = (b.size.width / WINDOW_S as f32).max(px(2.));
            for (x, color) in &marks {
                let left = b.origin.x + b.size.width * *x - w;
                window.paint_quad(fill(
                    Bounds::new(point(left, b.origin.y), size(w, b.size.height)),
                    *color,
                ));
            }
        },
    )
    .h(px(28.))
    .w_full();

    let count = |b: Blame| blames.iter().filter(|(_, x)| *x == b).count();
    let legend = h_flex()
        .gap_4()
        .flex_wrap()
        .text_xs()
        .text_color(p.muted)
        .children(
            [Blame::Lan, Blame::Dish, Blame::Satellite, Blame::Internet]
                .into_iter()
                .map(|b| {
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(div().size(px(8.)).rounded(px(2.)).bg(blame_color(b)))
                        .child(format!("{} {} s", b.label(), count(b)))
                }),
        );

    card(p)
        .child(
            h_flex()
                .justify_between()
                .child(section("FIRST FAILING SEGMENT", p.muted))
                .child(
                    div()
                        .text_xs()
                        .text_color(p.muted)
                        .child("each mark is a second with loss to 1.1.1.1 · last 15 min"),
                ),
        )
        .child(strip)
        .child(
            h_flex()
                .justify_between()
                .text_xs()
                .text_color(p.muted)
                .child("-15 min")
                .child("now"),
        )
        .child(legend)
}

// ── Per-hop table

fn hops_card(p: Palette, hops: &[HopData], now: i64) -> Div {
    let header = h_flex()
        .gap_4()
        .text_xs()
        .text_color(p.muted)
        .child(div().w(px(130.)).child("Hop"))
        .child(div().w(px(130.)).child("Address"))
        .child(div().w(px(90.)).child("Loss 1 min"))
        .child(div().w(px(90.)).child("Loss 15 min"))
        .child(div().w(px(70.)).child("p50"))
        .child(div().w(px(70.)).child("p95"))
        .child(div().w(px(70.)).child("max"));
    let rows = hops.iter().map(|h| {
        let m = summarize(&h.secs, now, 60);
        let q = summarize(&h.secs, now, WINDOW_S);
        let loss_color = |v: f64| {
            if v > 0.01 {
                p.danger
            } else if v > 0.0 {
                p.warning
            } else {
                p.fg
            }
        };
        h_flex()
            .gap_4()
            .text_sm()
            .child(div().w(px(130.)).text_color(p.fg).child(h.hop.label()))
            .child(
                div()
                    .w(px(130.))
                    .text_color(p.muted)
                    .child(h.addr.to_string()),
            )
            .child(
                div()
                    .w(px(90.))
                    .text_color(loss_color(m.loss()))
                    .child(format!("{:.1}%", m.loss() * 100.0)),
            )
            .child(
                div()
                    .w(px(90.))
                    .text_color(loss_color(q.loss()))
                    .child(format!("{:.2}%", q.loss() * 100.0)),
            )
            .child(
                div()
                    .w(px(70.))
                    .text_color(p.fg)
                    .child(format!("{:.0} ms", q.p50_ms)),
            )
            .child(
                div()
                    .w(px(70.))
                    .text_color(p.fg)
                    .child(format!("{:.0} ms", q.p95_ms)),
            )
            .child(
                div()
                    .w(px(70.))
                    .text_color(p.fg)
                    .child(format!("{:.0} ms", q.max_ms)),
            )
    });
    card(p)
        .child(section("HOPS", p.muted))
        .child(header)
        .children(rows)
        .child(div().text_xs().text_color(p.muted).child(
            "Pinged once a second, five times a second while this window is open. The router and dish answer locally; \
             the PoP (100.64.0.1) is the first hop past the satellite.",
        ))
}

// ── Handovers

fn handover_card(
    p: Palette,
    hops: &[HopData],
    bursts: &[Burst],
    history: Option<&dish::History>,
    now: i64,
) -> Div {
    // Where in the 15 s slot: our loss to the PoP, and the dish's own ping-drop rate.
    let pop = hops.iter().find(|h| h.hop == Hop::Pop);
    let by_slot = pop.map(|h| loss_by_slot(&h.secs)).unwrap_or([(0, 0); 15]);
    let mut dish_drop = [(0.0f64, 0u32); 15];
    if let Some(h) = history {
        let n = h.ping_drop.len() as i64;
        for (i, v) in h.ping_drop.iter().enumerate() {
            let t = now - (n - 1 - i as i64);
            let o = slot_offset(t);
            dish_drop[o].0 += *v as f64;
            dish_drop[o].1 += 1;
        }
    }
    // Display order: -7 s … handover … +7 s.
    let order: Vec<usize> = (-7i64..=7).map(|d| d.rem_euclid(15) as usize).collect();
    let ours: Vec<f32> = order
        .iter()
        .map(|&o| {
            if by_slot[o].1 == 0 {
                0.0
            } else {
                by_slot[o].0 as f32 / by_slot[o].1 as f32
            }
        })
        .collect();
    let dish: Vec<f32> = order
        .iter()
        .map(|&o| {
            if dish_drop[o].1 == 0 {
                0.0
            } else {
                (dish_drop[o].0 / dish_drop[o].1 as f64) as f32
            }
        })
        .collect();
    let total_lost: u32 = by_slot.iter().map(|x| x.0).sum();
    let at_handover = by_slot[0].0 + by_slot[1].0;
    let share = if total_lost == 0 {
        None
    } else {
        Some(at_handover as f32 / total_lost as f32)
    };
    let y_max = ours
        .iter()
        .chain(dish.iter())
        .copied()
        .fold(0.0f32, f32::max)
        .max(0.001);
    let (bar_color, line_color): (Hsla, Hsla) = (rgb(0xf472b6).into(), rgb(0x2dd4bf).into());
    let base = p.muted.opacity(0.3);
    let counts: Vec<(u32, u32)> = order.iter().map(|&o| by_slot[o]).collect();
    let (fg, card_bg, hover_bg) = (p.fg, p.card, p.muted.opacity(0.12));

    let slot_chart = canvas(
        |b, window, _| window.insert_hitbox(b, HitboxBehavior::Normal),
        move |b, hitbox, window, cx| {
            let n = ours.len() as f32;
            let slot_w = b.size.width / n;
            // Hovered slot: highlight its column (the label is drawn last, on top).
            let hovered = hitbox.is_hovered(window).then(|| {
                let x = window.mouse_position().x - b.origin.x;
                ((f32::from(x) / f32::from(slot_w)) as usize).min(ours.len() - 1)
            });
            if let Some(i) = hovered {
                window.paint_quad(fill(
                    Bounds::new(
                        point(b.origin.x + slot_w * i as f32, b.origin.y),
                        size(slot_w, b.size.height),
                    ),
                    hover_bg,
                ));
                // Keep following the pointer.
                window.request_animation_frame();
            }
            let y = |v: f32| b.origin.y + b.size.height * (1.0 - v / y_max);
            window.paint_quad(fill(
                Bounds::new(
                    point(b.origin.x, b.origin.y + b.size.height),
                    size(b.size.width, px(1.)),
                ),
                base,
            ));
            for (i, v) in ours.iter().enumerate() {
                if *v <= 0.0 {
                    continue;
                }
                let x = b.origin.x + slot_w * i as f32 + slot_w * 0.2;
                let top = y(*v);
                window.paint_quad(fill(
                    Bounds::new(
                        point(x, top),
                        size(slot_w * 0.6, b.origin.y + b.size.height - top),
                    ),
                    bar_color.opacity(0.8),
                ));
            }
            let mut path = PathBuilder::stroke(px(2.));
            for (i, v) in dish.iter().enumerate() {
                let pt = point(b.origin.x + slot_w * (i as f32 + 0.5), y(*v));
                if i == 0 {
                    path.move_to(pt);
                } else {
                    path.line_to(pt);
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, line_color);
            }
            if let Some(i) = hovered {
                let d = i as i32 - 7;
                let when = match d {
                    0 => "at the handover".to_string(),
                    d => format!("{d:+} s from the handover"),
                };
                let (lost, seen) = counts[i];
                let text = format!(
                    "{when}: loss in {lost} of {seen} s ({:.1}%) · dish drop {:.2}%",
                    ours[i] * 100.0,
                    dish[i] * 100.0
                );
                let anchor = point(b.origin.x + slot_w * (i as f32 + 0.5), b.origin.y + px(14.));
                crate::skyview::paint_label(window, cx, b, anchor, text, fg, card_bg);
            }
        },
    )
    .h(px(150.))
    .w_full();
    let slot_labels = h_flex()
        .text_xs()
        .text_color(p.muted)
        .children((-7i32..=7).map(|d| {
            div().flex_1().text_center().child(match d {
                0 => "handover".to_string(),
                d if d % 2 == 0 => format!("{d:+} s"),
                _ => String::new(),
            })
        }));

    let left = v_flex()
        .flex_1()
        .min_w_0()
        .gap_2()
        .child(
            h_flex()
                .justify_between()
                .child(section("WHERE IN THE 15 S SLOT", p.muted))
                .child(div().text_xs().text_color(p.muted).child(match share {
                    Some(s) => format!("{:.0}% of lost seconds at the handover", s * 100.0),
                    None => "no loss to the PoP yet".into(),
                })),
        )
        .child(slot_chart)
        .child(slot_labels)
        .child(
            h_flex()
                .gap_4()
                .text_xs()
                .text_color(p.muted)
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(div().size(px(8.)).bg(bar_color))
                        .child("our pings to the PoP lost"),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(div().size(px(8.)).bg(line_color))
                        .child("dish-reported drop rate"),
                ),
        );

    v_flex().gap_3().child(
        card(p)
            .child(
                h_flex()
                    .justify_between()
                    .child(section("HANDOVERS", p.muted))
                    .child(div().text_xs().text_color(p.muted).child(
                        "Starlink reschedules every 15 s, at :12, :27, :42 and :57 past each minute",
                    )),
            )
            .child(h_flex().gap_6().items_start().child(left).child(burst_view(p, bursts))),
    )
}

/// RTT to the PoP around the reschedule: p50–p90 band over all bursts, the latest burst, and
/// how often each probe was lost.
fn burst_view(p: Palette, bursts: &[Burst]) -> Div {
    let offsets: Vec<i32> = (BURST_FROM_MS..=BURST_TO_MS)
        .step_by(BURST_STEP_MS as usize)
        .collect();
    let n = offsets.len();
    let mut band = Vec::with_capacity(n);
    let mut lost_rate = Vec::with_capacity(n);
    for &off in &offsets {
        let mut rtts: Vec<f32> = Vec::new();
        let (mut sent, mut lost) = (0u32, 0u32);
        for b in bursts {
            if let Some((_, r)) = b.probes.iter().find(|(o, _)| *o == off) {
                sent += 1;
                match r {
                    Some(ms) => rtts.push(*ms),
                    None => lost += 1,
                }
            }
        }
        rtts.sort_by(|a, b| a.total_cmp(b));
        let q = |q: f32| {
            rtts.get(((rtts.len() as f32 - 1.0) * q).round() as usize)
                .copied()
        };
        band.push((q(0.5), q(0.9)));
        lost_rate.push(if sent == 0 {
            0.0
        } else {
            lost as f32 / sent as f32
        });
    }
    let latest = bursts.last().cloned();
    let y_max = band
        .iter()
        .filter_map(|(_, p90)| *p90)
        .chain(
            latest
                .iter()
                .flat_map(|b| b.probes.iter().filter_map(|(_, r)| *r)),
        )
        .fold(0.0f32, f32::max)
        .max(10.0)
        * 1.1;
    let lost_max = lost_rate.iter().copied().fold(0.0f32, f32::max).max(0.01);
    let header_right = match &latest {
        Some(b) => {
            let lost = b.probes.iter().filter(|(_, r)| r.is_none()).count();
            let peak = b
                .probes
                .iter()
                .filter_map(|(_, r)| *r)
                .fold(0.0f32, f32::max);
            let at = chrono::DateTime::from_timestamp(b.slot_t, 0)
                .map(|t| {
                    t.with_timezone(&chrono::Local)
                        .format("%H:%M:%S")
                        .to_string()
                })
                .unwrap_or_default();
            format!(
                "latest {at} · lost {lost} · peak {peak:.0} ms · {} bursts",
                bursts.len()
            )
        }
        None => "waiting for the next handover…".into(),
    };
    let (band_color, line_color, lost_color, accent_lost) =
        (rgb(0x2dd4bf), p.fg, rgb(0xf472b6), rgb(0xef4444));
    let zero_x = (0 - BURST_FROM_MS) as f32 / (BURST_TO_MS - BURST_FROM_MS) as f32;
    let muted = p.muted;

    let chart = canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            let x = |i: usize| b.origin.x + b.size.width * (i as f32 / (n - 1).max(1) as f32);
            let y = |v: f32| b.origin.y + b.size.height * (1.0 - v / y_max);
            // Handover marker.
            window.paint_quad(fill(
                Bounds::new(
                    point(b.origin.x + b.size.width * zero_x, b.origin.y),
                    size(px(1.), b.size.height),
                ),
                muted.opacity(0.6),
            ));
            // p50–p90 band.
            let pts: Vec<(usize, f32, f32)> = band
                .iter()
                .enumerate()
                .filter_map(|(i, (a, c))| Some((i, (*a)?, (*c)?)))
                .collect();
            if pts.len() > 1 {
                let mut path = PathBuilder::fill();
                path.move_to(point(x(pts[0].0), y(pts[0].2)));
                for (i, _, hi) in &pts[1..] {
                    path.line_to(point(x(*i), y(*hi)));
                }
                for (i, lo, _) in pts.iter().rev() {
                    path.line_to(point(x(*i), y(*lo)));
                }
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, Hsla::from(band_color).opacity(0.3));
                }
            }
            // Latest burst.
            if let Some(latest) = &latest {
                let mut path = PathBuilder::stroke(px(1.5));
                let mut started = false;
                for (off, r) in &latest.probes {
                    let i = ((off - BURST_FROM_MS) / BURST_STEP_MS) as usize;
                    match r {
                        Some(ms) => {
                            let pt = point(x(i), y(*ms));
                            if started {
                                path.line_to(pt);
                            } else {
                                path.move_to(pt);
                                started = true;
                            }
                        }
                        None => {
                            started = false;
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(x(i) - px(1.), b.origin.y),
                                    size(px(3.), b.size.height),
                                ),
                                Hsla::from(accent_lost).opacity(0.9),
                            ));
                        }
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, line_color);
                }
            }
        },
    )
    .h(px(150.))
    .w_full();

    let loss_bars = canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            let w = b.size.width / n as f32;
            for (i, v) in lost_rate.iter().enumerate() {
                if *v <= 0.0 {
                    continue;
                }
                let h = b.size.height * (v / lost_max);
                window.paint_quad(fill(
                    Bounds::new(
                        point(b.origin.x + w * i as f32, b.origin.y + b.size.height - h),
                        size(w * 0.8, h),
                    ),
                    Hsla::from(lost_color),
                ));
            }
        },
    )
    .h(px(28.))
    .w_full();

    v_flex()
        .flex_1()
        .min_w_0()
        .gap_2()
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .child(section("AROUND THE HANDOVER", p.muted))
                .child(div().text_xs().text_color(p.muted).truncate().child(header_right)),
        )
        .child(chart)
        .child(
            h_flex()
                .justify_between()
                .text_xs()
                .text_color(p.muted)
                .child("-500 ms")
                .child("handover")
                .child("+500 ms")
                .child("+1000 ms"),
        )
        .child(loss_bars)
        .child(
            h_flex()
                .gap_4()
                .flex_wrap()
                .text_xs()
                .text_color(p.muted)
                .child(h_flex().gap_1p5().items_center().child(div().size(px(8.)).bg(band_color)).child("p50–p90 RTT"))
                .child(h_flex().gap_1p5().items_center().child(div().size(px(8.)).bg(p.fg)).child("latest handover"))
                .child(h_flex().gap_1p5().items_center().child(div().size(px(8.)).bg(lost_color)).child("how often each probe is lost")),
        )
        .child(div().text_xs().text_color(p.muted).child(
            "Pings the PoP every 20 ms from 0.5 s before to 1 s after each reschedule while this window is open.",
        ))
}
