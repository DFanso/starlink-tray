//! Dashboard "Sky" tab: Starlink satellites over the dish, its obstruction map underneath, and
//! the satellite that's most likely serving it.

use std::sync::Arc;

use chrono::Utc;
use gpui_kit::component::{StyledExt as _, h_flex, v_flex};
use gpui_kit::*;

use crate::{
    dashboard::{Palette, card, row},
    dish,
    pinger::slot_offset,
    popup::{compass, section},
    sky::{MIN_USABLE_EL, SatPos, Sky, TRAIL_FROM_S, TRAIL_TO_S},
};

const PLOT: f32 = 520.0;

pub(crate) fn sky_tab(
    p: Palette,
    sky: Option<Sky>,
    has_location: bool,
    dish: Option<&dish::Status>,
    map: Option<(Arc<Image>, f32)>,
    reset: Option<AnyElement>,
    reset_note: Option<Result<chrono::DateTime<chrono::Local>, String>>,
) -> Div {
    let Some(sky) = sky.filter(|_| has_location) else {
        return v_flex().child(card(p).child(section("SKY", p.muted)).child(
            div().text_sm().text_color(p.muted).child(if has_location {
                "Loading satellite positions…"
            } else {
                "The sky view needs the dish's location, which comes from your Starlink account. Sign in from the \
                 tray menu and refresh."
            }),
        ));
    };

    let usable = sky.visible.iter().filter(|s| s.el >= MIN_USABLE_EL).count();
    let serving = sky.serving.clone();
    let boresight = dish.map(|d| (d.boresight_az, d.boresight_el));

    // ── Polar plot
    let gold: Hsla = rgb(0xf5b942).into();
    let dim = p.muted.opacity(0.55);
    let ring = p.muted.opacity(0.35);
    let usable_ring = gold.opacity(0.45);
    let fg = p.fg;
    let sats = sky.visible.clone();
    let serving_pos = serving.as_ref().map(|s| s.sat.clone());
    let computed_at = sky.at;
    let label_bg = p.card;
    let plot_canvas = canvas(
        |b, window, _| window.insert_hitbox(b, HitboxBehavior::Normal),
        move |b, hitbox, window, cx| {
            let c = point(
                b.origin.x + b.size.width / 2.0,
                b.origin.y + b.size.height / 2.0,
            );
            let radius = b.size.width.min(b.size.height) / 2.0 - px(14.);
            let at = |az: f64, el: f64| {
                let r = radius * ((90.0 - el.clamp(0.0, 90.0)) / 90.0) as f32;
                let a = az.to_radians() as f32;
                point(c.x + r * a.sin(), c.y - r * a.cos())
            };
            let circle = |window: &mut Window, el: f64, color: Hsla, width: f32| {
                let r = radius * ((90.0 - el) / 90.0) as f32;
                window.paint_quad(
                    fill(
                        Bounds::centered_at(c, size(r * 2.0, r * 2.0)),
                        transparent_black(),
                    )
                    .corner_radii(r)
                    .border_widths(px(width))
                    .border_color(color),
                );
            };
            circle(window, 0.0, ring, 1.0);
            circle(window, 45.0, ring, 1.0);
            circle(window, 70.0, ring, 1.0);
            circle(window, MIN_USABLE_EL, usable_ring, 1.5);
            // Cross hairs.
            window.paint_quad(fill(
                Bounds::new(point(c.x - radius, c.y), size(radius * 2.0, px(1.))),
                ring.opacity(0.5),
            ));
            window.paint_quad(fill(
                Bounds::new(point(c.x, c.y - radius), size(px(1.), radius * 2.0)),
                ring.opacity(0.5),
            ));

            // Glide between the tracker's once-a-second updates.
            let dt = computed_at.map_or(0.0, |t| {
                ((Utc::now() - t).num_milliseconds() as f64 / 1000.0).clamp(0.0, 2.0)
            });

            // The satellite under the pointer, if any.
            let mouse = window.mouse_position();
            let hovered = hitbox
                .is_hovered(window)
                .then(|| {
                    sats.iter()
                        .filter_map(|s| {
                            let (az, el) = s.ahead(dt);
                            (el > 0.0).then(|| (s, at(az, el)))
                        })
                        .map(|(s, pt)| {
                            let (dx, dy) = (f32::from(pt.x - mouse.x), f32::from(pt.y - mouse.y));
                            (s, pt, dx * dx + dy * dy)
                        })
                        .filter(|(_, _, d2)| *d2 <= 12.0 * 12.0)
                        .min_by(|a, b| a.2.total_cmp(&b.2))
                })
                .flatten();

            // Trails: where each usable satellite is heading over the next minute; the full
            // three-minute path for the connected and the hovered one.
            let trail =
                |window: &mut Window, s: &SatPos, from: i32, to: i32, color: Hsla, width: f32| {
                    let mut path = PathBuilder::stroke(px(width));
                    let mut started = false;
                    for &(k, az, el) in s.trail.iter().filter(|(k, ..)| (from..=to).contains(k)) {
                        // Anchor the segment that starts "now" to the gliding dot.
                        let (az, el) = if k == 0 { s.ahead(dt) } else { (az, el) };
                        if el <= 0.0 {
                            started = false;
                            continue;
                        }
                        if started {
                            path.line_to(at(az, el));
                        } else {
                            path.move_to(at(az, el));
                            started = true;
                        }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                };
            for s in sats.iter().filter(|s| s.el >= MIN_USABLE_EL) {
                trail(window, s, 0, 60, gold.opacity(0.28), 1.0);
            }
            if let Some(s) = &serving_pos {
                trail(window, s, TRAIL_FROM_S, 0, gold.opacity(0.45), 2.0);
                trail(window, s, 0, TRAIL_TO_S, gold.opacity(0.9), 2.0);
            }
            if let Some((s, _, _)) = hovered {
                trail(window, s, TRAIL_FROM_S, 0, fg.opacity(0.35), 1.5);
                trail(window, s, 0, TRAIL_TO_S, fg.opacity(0.8), 1.5);
            }

            for s in &sats {
                let (az, el) = s.ahead(dt);
                if el <= 0.0 {
                    continue;
                }
                let ok = el >= MIN_USABLE_EL;
                let d = if ok { px(6.) } else { px(3.) };
                window.paint_quad(
                    fill(
                        Bounds::centered_at(at(az, el), size(d, d)),
                        if ok { gold } else { dim },
                    )
                    .corner_radii(d / 2.0),
                );
            }
            if let Some((az, el)) = boresight {
                let pt = at(az, el);
                window.paint_quad(fill(
                    Bounds::new(point(pt.x - px(6.), pt.y), size(px(13.), px(1.5))),
                    fg,
                ));
                window.paint_quad(fill(
                    Bounds::new(point(pt.x, pt.y - px(6.)), size(px(1.5), px(13.))),
                    fg,
                ));
            }
            if let Some(s) = &serving_pos {
                let (az, el) = s.ahead(dt);
                let pt = at(az, el);
                let mut path = PathBuilder::stroke(px(2.));
                path.move_to(c);
                path.line_to(pt);
                if let Ok(path) = path.build() {
                    window.paint_path(path, gold);
                }
                window.paint_quad(
                    fill(
                        Bounds::centered_at(pt, size(px(16.), px(16.))),
                        transparent_black(),
                    )
                    .corner_radii(px(8.))
                    .border_widths(px(2.))
                    .border_color(gold),
                );
                paint_label(
                    window,
                    cx,
                    b,
                    pt,
                    format!("{} · connected", s.name),
                    gold,
                    label_bg,
                );
            }

            // Hover: name the satellite nearest the pointer.
            {
                if let Some((s, pt, _)) = hovered {
                    let (az, el) = s.ahead(dt);
                    window.paint_quad(
                        fill(
                            Bounds::centered_at(pt, size(px(14.), px(14.))),
                            transparent_black(),
                        )
                        .corner_radii(px(7.))
                        .border_widths(px(1.5))
                        .border_color(fg),
                    );
                    let text = format!(
                        "{} · {el:.0}° up · {:.0}° {} · {:.0} km",
                        s.name,
                        az,
                        short_compass(az),
                        s.range_km
                    );
                    paint_label(window, cx, b, pt, text, fg, label_bg);
                }
            }
        },
    )
    .absolute()
    .size_full();

    // Obstruction map under the plot, scaled so its edge sits at its max zenith angle.
    let radius = PLOT / 2.0 - 14.0;
    let map_layer = map.map(|(image, max_theta)| {
        let r = radius * (max_theta / 90.0);
        img(image)
            .absolute()
            .left(px(PLOT / 2.0 - r))
            .top(px(PLOT / 2.0 - r))
            .size(px(r * 2.0))
            .rounded_full()
            .opacity(0.35)
    });
    let label = |text: &'static str, x: f32, y: f32| {
        div()
            .absolute()
            .left(px(x - 10.0))
            .top(px(y - 9.0))
            .w(px(20.))
            .text_center()
            .text_xs()
            .text_color(p.muted)
            .child(text)
    };
    let plot = div()
        .relative()
        .size(px(PLOT))
        .flex_none()
        .children(map_layer)
        .child(plot_canvas)
        .child(label("N", PLOT / 2.0, 6.0))
        .child(label("S", PLOT / 2.0, PLOT - 6.0))
        .child(label("W", 6.0, PLOT / 2.0))
        .child(label("E", PLOT - 6.0, PLOT / 2.0));

    let legend = h_flex()
        .gap_4()
        .flex_wrap()
        .text_xs()
        .text_color(p.muted)
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(div().size(px(7.)).rounded_full().bg(gold))
                .child(format!("{usable} usable (above {MIN_USABLE_EL:.0}°)")),
        )
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(div().size(px(5.)).rounded_full().bg(dim))
                .child(format!(
                    "{} above the horizon",
                    sky.visible.iter().filter(|s| s.el > 0.0).count()
                )),
        )
        .child(div().child(format!("{} tracked", sky.tracked)))
        .child(div().child("+ dish pointing"))
        .child(div().child("lines: next minute"));

    let left = card(p)
        .flex_none()
        .child(
            h_flex()
                .justify_between()
                .child(section("SKY OVER THE DISH", p.muted))
                .child(
                    div()
                        .text_xs()
                        .text_color(p.muted)
                        .child("north up · rings at 0°, 25°, 45°, 70° elevation"),
                ),
        )
        .child(plot)
        .child(legend);

    // ── Serving satellite panel
    let next_in = 15 - slot_offset(Utc::now().timestamp());
    let mut right = card(p).flex_1().min_w_0().child(
        h_flex()
            .justify_between()
            .child(section("SERVING SATELLITE", p.muted))
            .child(match &serving {
                Some(s) => badge(format!("matched · fit {:.2}°", s.fit_deg), p.green),
                None if sky.changed_cells == Some(0) => badge("map complete".into(), p.muted),
                None => badge("estimating…".into(), p.muted),
            }),
    );
    match &serving {
        Some(s) => {
            let one_way_ms = s.sat.range_km / 299_792.458 * 1000.0;
            right = right
                .child(
                    div()
                        .text_2xl()
                        .font_semibold()
                        .text_color(gold)
                        .child(s.sat.name.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.muted)
                        .child(format!("NORAD {}", s.sat.norad)),
                )
                .child(
                    h_flex()
                        .gap_3()
                        .child(stat(format!("{:.0}°", s.sat.el), "ELEVATION", p))
                        .child(stat(
                            format!("{:.0}° {}", s.sat.az, short_compass(s.sat.az)),
                            "AZIMUTH",
                            p,
                        ))
                        .child(stat(format!("{:.0} km", s.sat.range_km), "RANGE", p)),
                )
                .child(
                    h_flex()
                        .gap_3()
                        .child(stat(format!("{:.0} km", s.sat.alt_km), "ALTITUDE", p))
                        .child(stat(format!("{one_way_ms:.1} ms"), "ONE-WAY", p))
                        .child(stat(format!("{:.2}°", s.fit_deg), "ARC FIT", p)),
                )
                .child(div().text_xs().text_color(p.muted).child(format!(
                    "Identified for the slot starting {}",
                    s.slot_start.with_timezone(&chrono::Local).format("%H:%M:%S")
                )));
        }
        None => {
            let why = match sky.changed_cells {
                Some(0) => {
                    "The dish didn't paint any new obstruction-map cells during the last slot. It only does that \
                            while its map is still filling in (after a reboot, a move or a map reset), so the serving \
                            satellite can't be picked out right now. These are the satellites it can use:"
                }
                Some(_) => {
                    "The dish's newest obstruction-map arc didn't line up with any satellite track. Trying again \
                            next slot. Satellites the dish can use:"
                }
                None => {
                    "Comparing the dish's obstruction map at the start and end of a 15 s slot with every \
                         satellite's track. Satellites the dish can use:"
                }
            };
            let mut usable: Vec<_> = sky
                .visible
                .iter()
                .filter(|s| s.el >= MIN_USABLE_EL)
                .collect();
            usable.sort_by(|a, b| b.el.total_cmp(&a.el));
            right = right.child(div().text_sm().text_color(p.muted).child(why));
            if sky.changed_cells == Some(0) || reset_note.is_some() {
                let note = match &reset_note {
                    Some(Ok(t)) => format!(
                        "Map reset at {}. The dish paints a new arc each slot, so a match should show up within a slot or two.",
                        t.format("%H:%M")
                    ),
                    Some(Err(e)) => format!("Couldn't reset the map: {e}"),
                    None => "This resets the dish's obstruction map (like the Starlink app's Reset obstruction map) so it paints the connected satellite's path again; a match shows up a slot or two later. The map rebuilds over the next few hours."
                        .into(),
                };
                let color = if matches!(reset_note, Some(Err(_))) {
                    p.danger
                } else {
                    p.muted
                };
                right = right.child(
                    h_flex().gap_3().items_center().children(reset).child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(color)
                            .child(note),
                    ),
                );
            }
            right = right.child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .text_xs()
                            .text_color(p.muted)
                            .child(div().flex_1().child("SATELLITE"))
                            .child(div().w(px(64.)).text_right().child("ELEV"))
                            .child(div().w(px(80.)).text_right().child("AZIMUTH"))
                            .child(div().w(px(80.)).text_right().child("RANGE")),
                    )
                    .children(usable.iter().take(8).map(|s| {
                        h_flex()
                            .text_sm()
                            .child(div().flex_1().min_w_0().truncate().child(s.name.clone()))
                            .child(div().w(px(64.)).text_right().child(format!("{:.0}°", s.el)))
                            .child(div().w(px(80.)).text_right().child(format!(
                                "{:.0}° {}",
                                s.az,
                                short_compass(s.az)
                            )))
                            .child(
                                div()
                                    .w(px(80.))
                                    .text_right()
                                    .text_color(p.muted)
                                    .child(format!("{:.0} km", s.range_km)),
                            )
                    })),
            );
        }
    }
    right = right
        .child(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .justify_between()
                        .text_xs()
                        .text_color(p.muted)
                        .child("NEXT HANDOVER")
                        .child(div().text_color(gold).child(format!("in {next_in} s"))),
                )
                .child(handover_bar(p.muted.opacity(0.25), gold)),
        )
        .children(boresight.map(|(az, el)| {
            row("Dish pointing", format!("{} ({:.0}°), {el:.0}° up", compass(az), az.rem_euclid(360.0)), p)
        }))
        .children(sky.catalog_error.clone().map(|e| div().text_xs().text_color(p.danger).child(format!("Orbit data: {e}"))))
        .child(div().text_xs().text_color(p.muted).child(
            "Positions from SpaceX's orbit predictions (via Celestrak), refreshed every 4 hours. The serving satellite \
             is inferred, not reported by the dish.",
        ));

    v_flex()
        .gap_4()
        .child(h_flex().gap_4().items_start().child(left).child(right))
}

/// A small tag next to `pt`, kept inside `area`.
pub(crate) fn paint_label(
    window: &mut Window,
    cx: &mut App,
    area: Bounds<Pixels>,
    pt: Point<Pixels>,
    text: String,
    color: Hsla,
    bg: Hsla,
) {
    let font_size = px(12.);
    let run = TextRun {
        len: text.len(),
        font: window.text_style().font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(text.into(), font_size, &[run], None);
    let (pad_x, h) = (px(6.), px(20.));
    let w = line.width() + pad_x * 2.0;
    let mut x = pt.x + px(12.);
    if x + w > area.origin.x + area.size.width {
        x = pt.x - px(12.) - w;
    }
    let y = (pt.y - h / 2.0)
        .max(area.origin.y)
        .min(area.origin.y + area.size.height - h);
    let bounds = Bounds::new(point(x, y), size(w, h));
    window.paint_quad(
        fill(bounds, bg.opacity(0.92))
            .corner_radii(px(4.))
            .border_widths(px(1.))
            .border_color(color.opacity(0.5)),
    );
    let _ = line.paint(
        point(x + pad_x, y + (h - font_size * 1.3) / 2.0),
        font_size * 1.3,
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// Progress through the current 15 s scheduling slot, drawn from the wall clock every frame so it
/// sweeps smoothly instead of stepping once a second.
fn handover_bar(track: Hsla, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            let ms = Utc::now().timestamp_millis();
            let frac = (ms - 12_000).rem_euclid(15_000) as f32 / 15_000.0;
            let r = b.size.height / 2.0;
            window.paint_quad(fill(b, track).corner_radii(r));
            if frac > 0.0 {
                let w = (b.size.width * frac).max(b.size.height);
                window.paint_quad(
                    fill(Bounds::new(b.origin, size(w, b.size.height)), color).corner_radii(r),
                );
            }
        },
    )
    .h(px(4.))
    .w_full()
}

fn badge(text: String, color: Hsla) -> Div {
    h_flex()
        .gap_1p5()
        .items_center()
        .px_2()
        .py_0p5()
        .rounded_full()
        .border_1()
        .border_color(color.opacity(0.5))
        .text_xs()
        .text_color(color)
        .child(div().size(px(6.)).rounded_full().bg(color))
        .child(text)
}

fn stat(value: String, label: &'static str, p: Palette) -> Div {
    v_flex()
        .flex_1()
        .gap_0p5()
        .child(div().text_xs().text_color(p.muted).child(label))
        .child(
            div()
                .text_lg()
                .font_semibold()
                .text_color(p.fg)
                .child(value),
        )
}

fn short_compass(az: f64) -> &'static str {
    const DIRS: [&str; 16] = [
        "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW",
        "NW", "NNW",
    ];
    DIRS[(((az.rem_euclid(360.0) + 11.25) / 22.5) as usize) % 16]
}
