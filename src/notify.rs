//! Desktop notifications: Starlink outages (and when the connection comes back), new dish alerts,
//! and the data cap filling up on plans that have one.

use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

use chrono::{DateTime, Local, Utc};

use crate::{dish, usage::Usage};

/// Don't report outages shorter than this; handovers drop the link for a moment all the time.
const OUTAGE_MIN: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub title: String,
    pub body: String,
}

impl Note {
    fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
        }
    }
}

struct Outage {
    since: Instant,
    started: DateTime<Local>,
    cause: String,
    notified: bool,
}

#[derive(Default)]
pub struct Notifier {
    outage: Option<Outage>,
    /// Dish alerts already seen (`None` until the first live status, so alerts that are already
    /// active at start-up don't pop up every time the app starts).
    alerts: Option<BTreeSet<String>>,
    /// Highest data-cap level reported this cycle: (cycle start, 80 or 100).
    usage_level: Option<(DateTime<Utc>, u8)>,
}

impl Notifier {
    /// What changed since the last live dish status. `None` (not on the Starlink network, or the
    /// dish didn't answer) changes nothing: that could just as well be this computer offline.
    pub fn dish(&mut self, live: Option<&dish::Status>, now: Instant) -> Vec<Note> {
        let Some(st) = live else { return Vec::new() };
        let mut notes = Vec::new();

        match (&st.outage, &mut self.outage) {
            (Some(cause), None) => {
                self.outage = Some(Outage {
                    since: now,
                    started: Local::now(),
                    cause: cause.clone(),
                    notified: false,
                });
            }
            (Some(cause), Some(o)) => {
                o.cause = cause.clone();
                if !o.notified && now.duration_since(o.since) >= OUTAGE_MIN {
                    o.notified = true;
                    notes.push(Note::new(
                        "Starlink is down",
                        format!("{} since {}", o.cause, o.started.format("%H:%M")),
                    ));
                }
            }
            (None, Some(o)) => {
                if o.notified {
                    notes.push(Note::new(
                        "Starlink is back",
                        format!(
                            "after {} ({})",
                            fmt_duration(now.duration_since(o.since)),
                            o.cause.to_lowercase()
                        ),
                    ));
                }
                self.outage = None;
            }
            (None, None) => {}
        }

        let current: BTreeSet<String> = st.alerts.iter().cloned().collect();
        if let Some(seen) = &self.alerts {
            for alert in current.difference(seen) {
                notes.push(Note::new("Starlink dish alert", alert.clone()));
            }
        }
        self.alerts = Some(current);
        notes
    }

    /// Data cap at 80 % / 100 %, once per level per billing cycle. Unlimited plans never notify.
    pub fn usage(&mut self, usage: Option<&Usage>) -> Vec<Note> {
        let Some(u) = usage else { return Vec::new() };
        let Some(limit) = u.limit_gb.filter(|l| *l > 0.0) else {
            return Vec::new();
        };
        let level = if u.total_gb >= limit {
            100
        } else if u.total_gb >= 0.8 * limit {
            80
        } else {
            0
        };
        let reported = match self.usage_level {
            Some((cycle, l)) if cycle == u.cycle_start => l,
            _ => 0,
        };
        self.usage_level = Some((u.cycle_start, level.max(reported)));
        if level <= reported {
            return Vec::new();
        }
        let used = crate::usage::fmt_gb(u.total_gb);
        let cap = crate::usage::fmt_gb(limit);
        vec![if level == 100 {
            Note::new(
                "Starlink data cap reached",
                format!("{used} of {cap} used this billing cycle"),
            )
        } else {
            Note::new(
                "Starlink data at 80 %",
                format!("{used} of {cap} used this billing cycle"),
            )
        }]
    }
}

fn fmt_duration(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min {} s", s / 60, s % 60),
        _ => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

/// Shows a desktop notification (on a worker thread: some platforms block while delivering).
pub fn show(note: Note) {
    log::info!("notification: {}: {}", note.title, note.body);
    std::thread::spawn(move || {
        if let Err(e) = notify_rust::Notification::new()
            .appname("Starlink tray")
            .summary(&note.title)
            .body(&note.body)
            .show()
        {
            log::warn!("notification failed: {e}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(outage: Option<&str>, alerts: &[&str]) -> dish::Status {
        dish::Status {
            outage: outage.map(str::to_string),
            alerts: alerts.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn outage_needs_15_s_and_reports_recovery() {
        let mut n = Notifier::default();
        let t0 = Instant::now();
        assert!(
            n.dish(Some(&status(Some("No satellites"), &[])), t0)
                .is_empty()
        );
        assert!(
            n.dish(
                Some(&status(Some("No satellites"), &[])),
                t0 + Duration::from_secs(10)
            )
            .is_empty()
        );
        // The dish not answering says nothing either way.
        assert!(n.dish(None, t0 + Duration::from_secs(12)).is_empty());
        let down = n.dish(
            Some(&status(Some("No satellites"), &[])),
            t0 + Duration::from_secs(16),
        );
        assert_eq!(down.len(), 1);
        assert_eq!(down[0].title, "Starlink is down");
        // Only once.
        assert!(
            n.dish(
                Some(&status(Some("No satellites"), &[])),
                t0 + Duration::from_secs(30)
            )
            .is_empty()
        );
        let up = n.dish(Some(&status(None, &[])), t0 + Duration::from_secs(95));
        assert_eq!(
            up,
            vec![Note::new(
                "Starlink is back",
                "after 1 min 35 s (no satellites)"
            )]
        );
    }

    #[test]
    fn short_outage_is_silent() {
        let mut n = Notifier::default();
        let t0 = Instant::now();
        n.dish(Some(&status(Some("Obstructed"), &[])), t0);
        assert!(
            n.dish(Some(&status(None, &[])), t0 + Duration::from_secs(3))
                .is_empty()
        );
    }

    #[test]
    fn new_alerts_only() {
        let mut n = Notifier::default();
        let t0 = Instant::now();
        // Active at start-up: silent.
        assert!(
            n.dish(Some(&status(None, &["Thermal throttle"])), t0)
                .is_empty()
        );
        let notes = n.dish(
            Some(&status(None, &["Thermal throttle", "Slow Ethernet"])),
            t0,
        );
        assert_eq!(
            notes,
            vec![Note::new("Starlink dish alert", "Slow Ethernet")]
        );
        assert!(
            n.dish(Some(&status(None, &["Slow Ethernet"])), t0)
                .is_empty()
        );
        // Cleared and back again: new again.
        assert_eq!(
            n.dish(
                Some(&status(None, &["Slow Ethernet", "Thermal throttle"])),
                t0
            )
            .len(),
            1
        );
    }

    #[test]
    fn data_cap_levels_once_per_cycle() {
        let start = Utc::now();
        let mut u = Usage {
            service_line: "SL".into(),
            cycle_start: start,
            cycle_end: start + chrono::Duration::days(30),
            total_gb: 50.0,
            limit_gb: Some(100.0),
            daily: vec![],
            fetched_at: Local::now(),
        };
        let mut n = Notifier::default();
        assert!(n.usage(Some(&u)).is_empty());
        u.total_gb = 85.0;
        assert_eq!(n.usage(Some(&u))[0].title, "Starlink data at 80 %");
        assert!(n.usage(Some(&u)).is_empty());
        u.total_gb = 101.0;
        assert_eq!(n.usage(Some(&u))[0].title, "Starlink data cap reached");
        assert!(n.usage(Some(&u)).is_empty());
        // New cycle starts over.
        u.cycle_start = start + chrono::Duration::days(30);
        u.total_gb = 1.0;
        assert!(n.usage(Some(&u)).is_empty());
        u.limit_gb = None;
        u.total_gb = 1000.0;
        assert!(n.usage(Some(&u)).is_empty());
    }
}
