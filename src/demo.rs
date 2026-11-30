//! Demo mode (`STARLINK_TRAY_DEMO=1`, or `=light` / `=dark` to force a theme): shows the popup
//! with made-up data and no network access. Used for README screenshots.

use chrono::{Duration, Local, TimeZone as _, Utc};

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
            location: None,
        }),
        outage: false,
        speed_history: vec![],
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
