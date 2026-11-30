//! Demo mode (`STARLINK_TRAY_DEMO=1`, or `=light` / `=dark` to force a theme): shows the popup
//! (or, with `--dashboard`, the dashboard) with made-up data, without signing in or talking to a
//! dish. Used for README screenshots. The sky view still needs Celestrak's orbit data.

use chrono::{DateTime, Duration, Local, TimeZone as _, Utc};

use crate::{
    app::Snapshot,
    status::{Dish, Router, ServiceInfo, Telemetry},
    usage::Usage,
};

pub fn mode() -> Option<String> {
    std::env::var("STARLINK_TRAY_DEMO")
        .ok()
        .filter(|v| !v.is_empty())
}

pub fn snapshot() -> Snapshot {
    let now = Utc::now();
    let today = Utc.from_utc_datetime(&now.date_naive().and_hms_opt(0, 0, 0).unwrap());
    let cycle_start = today - Duration::days(17);
    // A plausible month: weekdays lighter, weekends heavier, today partial.
    let daily: Vec<f64> = (0..18)
        .map(|i| {
            let base = [21.4, 18.2, 24.9, 19.7, 22.3, 33.8, 36.1][i % 7];
            let wobble = ((i * 37 % 11) as f64 - 5.0) * 0.9;
            if i == 17 { 9.6 } else { base + wobble }
        })
        .collect();
    let total_gb = daily.iter().sum();
    let reported_at = Some(now - Duration::seconds(40));
    Snapshot {
        usage: Some(Usage {
            service_line: "SL-DEMO".into(),
            cycle_start,
            cycle_end: cycle_start + Duration::days(30),
            total_gb,
            limit_gb: None,
            daily,
            fetched_at: Local::now(),
        }),
        telemetry: Some(Telemetry {
            dish: Some(Dish {
                id: "ut-demo".into(),
                reported_at,
                downlink_mbps: Some(84.2),
                uplink_mbps: Some(11.6),
                ping_drop: Some(0.004),
                latency_ms: Some(29.0),
                obstruction_pct: Some(0.012),
                uptime_s: Some(3 * 86_400 + 7 * 3600),
                software: Some("2026.11.14.mr61234".into()),
                alerts: vec![],
            }),
            router: Some(Router {
                id: "router-demo".into(),
                reported_at,
                clients: Some(9),
                ..Default::default()
            }),
        }),
        service: Some(ServiceInfo {
            nickname: Some("Lake House".into()),
            device_ids: vec![],
            plan: Some("Residential".into()),
            active: true,
            paused: false,
            suspended: false,
            location: Some(LOCATION),
        }),
        outage: false,
        speed_history: speed_history(),
        speedtest: Some(crate::speedtest::SpeedResult {
            at: Local::now() - Duration::minutes(6),
            ping_ms: 31.0,
            jitter_ms: 4.0,
            down_mbps: 187.4,
            up_mbps: 21.3,
            bytes: Some(412_000_000),
            server: Some("SIN".into()),
        }),
    }
}

/// Where the demo dish "is" for the sky view: central Seattle, a public, made-up location.
pub const LOCATION: (f64, f64) = (47.61, -122.33);

/// Deterministic noise in 0..1.
fn noise(i: u64, salt: u64) -> f32 {
    let mut x = i.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ salt.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    x ^= x >> 29;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 32;
    (x % 10_000) as f32 / 10_000.0
}

/// Made-up live dish data: status, 15 minutes of history and an obstruction map with a tree in it.
pub fn dish_data() -> crate::dish::Data {
    use crate::dish::{Data, History, ObstructionMap, Outage, Status};
    let now = Utc::now();
    let n = 900u64;
    let t0 = now.timestamp() - n as i64;
    let mut h = History::default();
    for i in 0..n {
        let t = t0 + i as i64;
        let reschedule = crate::pinger::slot_offset(t) == 0;
        let spike = if reschedule && noise(i, 1) < 0.25 {
            25.0 + 40.0 * noise(i, 2)
        } else {
            0.0
        };
        h.latency_ms.push(26.0 + 8.0 * noise(i, 3) + spike);
        h.ping_drop.push(if reschedule && noise(i, 4) < 0.06 {
            1.0
        } else {
            0.0
        });
        // Mostly idle with a few downloads.
        let burst = |from: u64, len: u64, mbps: f32| {
            if (from..from + len).contains(&i) {
                mbps
            } else {
                0.0
            }
        };
        let down = 2.0
            + 6.0 * noise(i, 5)
            + burst(140, 45, 180.0)
            + burst(520, 20, 260.0)
            + burst(780, 60, 95.0);
        let up = 0.4 + 1.5 * noise(i, 6) + burst(140, 45, 8.0) + burst(610, 30, 18.0);
        h.down_mbps.push(down * (0.85 + 0.3 * noise(i, 7)));
        h.up_mbps.push(up);
        h.power_w
            .push(38.0 + 6.0 * noise(i, 8) + if down > 50.0 { 9.0 } else { 0.0 });
    }
    h.outages = [(n - 640, 1.2), (n - 380, 2.9), (n - 75, 0.8)]
        .into_iter()
        .map(|(i, d)| Outage {
            cause: "No pings".into(),
            start: DateTime::from_timestamp(t0 + i as i64, 0).unwrap_or(now),
            duration_s: d,
        })
        .collect();

    // 123 x 123 like the real dish; a tree to the north-east, low on the horizon.
    let (rows, cols, max_theta) = (123usize, 123usize, 72.0f32);
    let mut snr = vec![-1.0f32; rows * cols];
    for r in 0..rows {
        for c in 0..cols {
            let x = (c as f32 - 61.0) / 61.0;
            let y = (61.0 - r as f32) / 61.0;
            let rad = (x * x + y * y).sqrt();
            if rad > 1.0 {
                continue;
            }
            let az = x.atan2(y).to_degrees().rem_euclid(360.0);
            let el = 90.0 - rad * max_theta;
            let tree = (25.0..70.0).contains(&az) && el < 20.0 + 10.0 * ((az - 47.0) / 22.0).cos();
            snr[r * cols + c] = if tree { 0.1 } else { 1.0 };
        }
    }

    Data {
        status: Some(Status {
            at: Some(now),
            hardware: "rev4_prod2".into(),
            software: "2026.11.14.mr61234".into(),
            uptime_s: 3 * 86_400 + 7 * 3600 + 1234,
            down_mbps: *h.down_mbps.last().unwrap_or(&0.0) as f64,
            up_mbps: *h.up_mbps.last().unwrap_or(&0.0) as f64,
            latency_ms: Some(*h.latency_ms.last().unwrap_or(&30.0) as f64),
            ping_drop: 0.0,
            fraction_obstructed: 0.012,
            currently_obstructed: false,
            boresight_az: 2.0,
            boresight_el: 66.0,
            alerts: vec![],
            outage: None,
            eth_speed_mbps: 1000,
            gps_sats: 14,
            gps_valid: true,
            snr_ok: true,
        }),
        history: Some(h),
        map: Some(ObstructionMap {
            rows,
            cols,
            snr,
            max_theta_deg: max_theta,
        }),
        slot_pair: None,
        error: None,
    }
}

/// Made-up ping history for the Network tab: mostly clean, with loss around satellite reschedules
/// and a couple of Wi-Fi hiccups.
pub fn pinger() -> std::sync::Arc<crate::pinger::Pinger> {
    use std::{collections::VecDeque, net::Ipv4Addr};

    use crate::pinger::{BURST_FROM_MS, BURST_STEP_MS, BURST_TO_MS, Burst, Hop, HopData, Sec};
    let now = Utc::now().timestamp();
    let n = 900i64;
    let mut hops: Vec<HopData> = [
        (Hop::Router, Ipv4Addr::new(192, 168, 1, 1), 1.5f32),
        (Hop::Dish, Ipv4Addr::new(192, 168, 100, 1), 1.0),
        (Hop::Pop, Ipv4Addr::new(100, 64, 0, 1), 27.0),
        (Hop::Internet, Ipv4Addr::new(1, 1, 1, 1), 33.0),
    ]
    .into_iter()
    .map(|(hop, addr, _)| HopData {
        hop,
        addr,
        secs: VecDeque::new(),
    })
    .collect();
    let base = [1.5f32, 1.0, 27.0, 33.0];
    for k in 0..n {
        let t = now - n + k;
        let i = k as u64;
        let wifi = noise(i, 11) < 0.004;
        let sat = crate::pinger::slot_offset(t) <= 1 && noise(i, 12) < 0.07;
        let net = noise(i, 13) < 0.002;
        for (j, hop) in hops.iter_mut().enumerate() {
            let lost = match j {
                0 => wifi,
                1 => wifi,
                2 => wifi || sat,
                _ => wifi || sat || net,
            };
            let jitter = if j >= 2 {
                8.0 * noise(i, 20 + j as u64)
            } else {
                0.6 * noise(i, 20 + j as u64)
            };
            let rtt = base[j] + jitter;
            let sent = 5u16;
            let lost_n = if lost {
                1 + (noise(i, 30) * 2.0) as u16
            } else {
                0
            };
            hop.secs.push_back(Sec {
                t,
                sent,
                lost: lost_n,
                rtt_sum_ms: rtt * (sent - lost_n) as f32,
                rtt_max_ms: rtt + jitter,
            });
        }
    }
    let first_slot = (now - n..now)
        .find(|t| crate::pinger::slot_offset(*t) == 0)
        .unwrap_or(now);
    let bursts: Vec<Burst> = (0..)
        .map(|s| first_slot + 15 * s)
        .take_while(|t| *t < now)
        .map(|slot_t| {
            let probes = (BURST_FROM_MS..=BURST_TO_MS)
                .step_by(BURST_STEP_MS as usize)
                .map(|off| {
                    let i = (slot_t * 1000 + off as i64) as u64;
                    // Handover: a short gap and higher latency right after the reschedule.
                    let gap = (0..=60).contains(&off) && noise(i, 40) < 0.55;
                    let after = if off > 0 {
                        6.0 * (-(off as f32) / 300.0).exp()
                    } else {
                        0.0
                    };
                    (off, (!gap).then(|| 26.0 + after + 6.0 * noise(i, 41)))
                })
                .collect();
            Burst { slot_t, probes }
        })
        .collect();
    crate::pinger::Pinger::with_data(hops, bursts)
}

/// A few past speed tests for the Usage tab.
pub fn speed_history() -> Vec<crate::speedtest::SpeedResult> {
    [
        (26, 211.8, 24.1, 29.0),
        (50, 164.2, 18.7, 34.0),
        (75, 248.9, 27.3, 27.0),
        (98, 187.4, 21.3, 31.0),
    ]
    .into_iter()
    .rev()
    .map(|(h, down, up, ping)| crate::speedtest::SpeedResult {
        at: Local::now() - Duration::hours(h),
        ping_ms: ping,
        jitter_ms: 4.0,
        down_mbps: down,
        up_mbps: up,
        bytes: Some(380_000_000),
        server: Some("Starlink router".into()),
    })
    .collect()
}

/// Forces the demo theme (`light` / `dark`), or follows the system.
pub fn apply_theme(window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
    use gpui_kit::component::{Theme, ThemeMode};
    match mode().as_deref() {
        Some("light") => Theme::change(ThemeMode::Light, Some(window), cx),
        Some("dark") => Theme::change(ThemeMode::Dark, Some(window), cx),
        _ => Theme::sync_system_appearance(Some(window), cx),
    }
}
