//! Satellites over the dish: SGP4 propagation of every Starlink satellite from Celestrak's
//! SpaceX-supplied orbit data, and a best guess at which one is serving the dish.
//!
//! The serving satellite isn't reported by the dish, but its obstruction map is painted along
//! the path of whichever satellite it's talking to. Comparing the cells that changed during one
//! 15 s scheduling slot with each candidate's predicted track over the same interval picks it out.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

use anyhow::{Context as _, Result};
use chrono::{DateTime, Utc};

use crate::dish::ObstructionMap;

/// SpaceX's own ephemerides (more accurate than the public GP data), via Celestrak.
const SUPPLEMENTAL_URL: &str =
    "https://celestrak.org/NORAD/elements/supplemental/sup-gp.php?FILE=starlink&FORMAT=json";
const GP_URL: &str = "https://celestrak.org/NORAD/elements/gp.php?GROUP=starlink&FORMAT=json";
/// Celestrak asks clients not to download more often than the data changes.
const REFRESH: Duration = Duration::from_secs(4 * 3600);
/// After a failed download (Celestrak answers 403 until it has newer data than you last got).
const RETRY: Duration = Duration::from_secs(30 * 60);
/// Satellite trails: from this many seconds ago to this many ahead.
pub const TRAIL_FROM_S: i32 = -60;
pub const TRAIL_TO_S: i32 = 120;
/// Starlink dishes only use satellites above roughly this elevation.
pub const MIN_USABLE_EL: f64 = 25.0;

struct Sat {
    name: String,
    norad: u64,
    elements: sgp4::Elements,
    constants: sgp4::Constants,
}

#[derive(Clone, Debug)]
pub struct SatPos {
    pub name: String,
    pub norad: u64,
    pub az: f64,
    pub el: f64,
    pub range_km: f64,
    pub alt_km: f64,
    /// Apparent motion (degrees per second), so the sky view can glide between updates.
    pub az_rate: f64,
    pub el_rate: f64,
    /// Path across the sky: (seconds from now, azimuth, elevation), from a minute ago to two
    /// minutes ahead in 10 s steps.
    pub trail: Vec<(i32, f64, f64)>,
}

impl SatPos {
    /// Where it'll be `secs` after this position was computed.
    pub fn ahead(&self, secs: f64) -> (f64, f64) {
        (
            (self.az + self.az_rate * secs).rem_euclid(360.0),
            self.el + self.el_rate * secs,
        )
    }
}

#[derive(Clone, Debug)]
pub struct Serving {
    pub sat: SatPos,
    /// Median angular distance (degrees) between the slot's map cells and the satellite's track.
    pub fit_deg: f64,
    /// Start of the slot it was identified for.
    pub slot_start: DateTime<Utc>,
}

#[derive(Clone, Debug, Default)]
pub struct Sky {
    pub visible: Vec<SatPos>,
    pub tracked: usize,
    pub serving: Option<Serving>,
    pub catalog_error: Option<String>,
    /// Obstruction-map cells the dish painted during the last slot (None before the first slot).
    pub changed_cells: Option<usize>,
    pub at: Option<DateTime<Utc>>,
}

/// Observer position (degrees, km).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Observer {
    pub lat: f64,
    pub lon: f64,
    pub alt_km: f64,
}

/// Obstruction maps at the start and end of one slot: (from, to, before, after).
type SlotMaps = (DateTime<Utc>, DateTime<Utc>, ObstructionMap, ObstructionMap);

pub struct Tracker {
    sky: Mutex<Sky>,
    observer: Mutex<Option<Observer>>,
    /// Obstruction-map change for the last slot: (from, to, map before, map after).
    slot_maps: Mutex<Option<SlotMaps>>,
    /// Compute while the sky view is on screen.
    pub active: AtomicBool,
    /// Demo mode: pretend the highest usable satellite is the connected one.
    pub demo: AtomicBool,
}

impl Tracker {
    pub fn start() -> Arc<Self> {
        let t = Arc::new(Self {
            sky: Mutex::default(),
            observer: Mutex::new(None),
            slot_maps: Mutex::new(None),
            active: AtomicBool::new(false),
            demo: AtomicBool::new(false),
        });
        let t2 = t.clone();
        std::thread::Builder::new()
            .name("sky".into())
            .spawn(move || t2.run())
            .ok();
        t
    }

    pub fn sky(&self) -> Sky {
        self.sky.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn set_observer(&self, o: Option<Observer>) {
        if let Ok(mut cur) = self.observer.lock() {
            *cur = o;
        }
    }

    /// Two obstruction maps taken one slot apart.
    pub fn slot_maps(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        before: ObstructionMap,
        after: ObstructionMap,
    ) {
        if let Ok(mut m) = self.slot_maps.lock() {
            *m = Some((from, to, before, after));
        }
    }

    fn run(&self) {
        let mut sats: Vec<Sat> = Vec::new();
        let mut loaded_at: Option<SystemTime> = None;
        let mut matched_slot: Option<DateTime<Utc>> = None;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if !self.active.load(Ordering::Relaxed) {
                continue;
            }
            let Some(obs) = self.observer.lock().ok().and_then(|o| *o) else {
                continue;
            };

            if loaded_at.is_none_or(|t| t.elapsed().unwrap_or_default() > REFRESH) {
                match load_catalog() {
                    Ok(s) => {
                        log::info!("sky: {} satellites", s.len());
                        sats = s;
                        loaded_at = Some(SystemTime::now());
                        self.update(|sky| sky.catalog_error = None);
                    }
                    Err(e) => {
                        log::warn!("sky catalog: {e:#}");
                        self.update(|sky| sky.catalog_error = Some(format!("{e:#}")));
                        // Celestrak blocks clients that keep asking, so back off well before retrying.
                        loaded_at = Some(SystemTime::now() - REFRESH + RETRY);
                    }
                }
            }

            let now = Utc::now();
            let soon = now + chrono::Duration::seconds(1);
            let visible: Vec<SatPos> = sats
                .iter()
                .filter_map(|s| {
                    let mut p = position(s, &obs, now).filter(|p| p.el > -1.0)?;
                    if let Some(q) = position(s, &obs, soon) {
                        p.az_rate = (q.az - p.az + 540.0).rem_euclid(360.0) - 180.0;
                        p.el_rate = q.el - p.el;
                    }
                    p.trail = (TRAIL_FROM_S..=TRAIL_TO_S)
                        .step_by(10)
                        .filter_map(|k| {
                            let q = position(s, &obs, now + chrono::Duration::seconds(k as i64))?;
                            Some((k, q.az, q.el))
                        })
                        .collect();
                    Some(p)
                })
                .collect();

            // Identify the serving satellite once per new slot.
            let slot = self.slot_maps.lock().ok().and_then(|m| m.clone());
            let mut serving = None;
            let mut changed = None;
            if let Some((from, to, before, after)) = slot
                && matched_slot != Some(from)
            {
                matched_slot = Some(from);
                let (n, s) = match_serving(&sats, &obs, from, to, &before, &after);
                (changed, serving) = (Some(n), s);
                if let Some(s) = &serving {
                    log::info!("sky: serving {} (fit {:.2}°)", s.sat.name, s.fit_deg);
                }
            }

            if self.demo.load(Ordering::Relaxed) {
                let t = now.timestamp();
                let start = DateTime::from_timestamp(t - crate::pinger::slot_offset(t) as i64, 0);
                if matched_slot != start {
                    matched_slot = start;
                    serving = visible
                        .iter()
                        .filter(|p| p.el >= MIN_USABLE_EL)
                        .max_by(|a, b| a.el.total_cmp(&b.el))
                        .map(|p| Serving {
                            sat: p.clone(),
                            fit_deg: 0.42,
                            slot_start: start.unwrap_or(now),
                        });
                }
            }

            let tracked = sats.len();
            self.update(|sky| {
                sky.visible = visible;
                sky.tracked = tracked;
                sky.at = Some(now);
                if changed.is_some() {
                    sky.changed_cells = changed;
                }
                if serving.is_some() {
                    sky.serving = serving;
                }
                // Keep the serving satellite's position current.
                if let Some(s) = &mut sky.serving
                    && let Some(p) = sky.visible.iter().find(|p| p.norad == s.sat.norad)
                {
                    s.sat = p.clone();
                }
            });
        }
    }

    fn update(&self, f: impl FnOnce(&mut Sky)) {
        if let Ok(mut s) = self.sky.lock() {
            f(&mut s);
        }
    }
}

fn cache_path() -> std::path::PathBuf {
    crate::settings::data_dir().join("starlink-satellites.json")
}

fn load_catalog() -> Result<Vec<Sat>> {
    let path = cache_path();
    let fresh = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().unwrap_or_default() < REFRESH);
    let json = if fresh {
        std::fs::read_to_string(&path)?
    } else {
        match download(SUPPLEMENTAL_URL).or_else(|e| {
            log::warn!("sky: supplemental data failed ({e:#}); using public GP data");
            download(GP_URL)
        }) {
            Ok(json) => {
                let _ = std::fs::write(&path, &json);
                json
            }
            // Offline: an old copy is better than nothing.
            Err(e) => std::fs::read_to_string(&path).map_err(|_| e)?,
        }
    };
    parse_catalog(&json)
}

fn download(url: &str) -> Result<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .user_agent(concat!("starlink-tray/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let mut resp = agent.get(url).call()?;
    let body = resp
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_string()?;
    if !body.trim_start().starts_with('[') {
        anyhow::bail!(
            "unexpected response: {}",
            body.chars().take(80).collect::<String>()
        );
    }
    Ok(body)
}

fn parse_catalog(json: &str) -> Result<Vec<Sat>> {
    let elements: Vec<sgp4::Elements> = serde_json::from_str(json).context("orbit data")?;
    Ok(elements
        .into_iter()
        .filter_map(|e| {
            let constants = sgp4::Constants::from_elements(&e).ok()?;
            Some(Sat {
                name: e.object_name.clone().unwrap_or_default(),
                norad: e.norad_id,
                elements: e,
                constants,
            })
        })
        .collect())
}

/// Topocentric position of a satellite at `t`.
fn position(s: &Sat, obs: &Observer, t: DateTime<Utc>) -> Option<SatPos> {
    let minutes = s
        .elements
        .datetime_to_minutes_since_epoch(&t.naive_utc())
        .ok()?;
    let p = s.constants.propagate(minutes).ok()?;
    let ecef = teme_to_ecef(p.position, t);
    let (az, el, range_km) = look_angles(obs, ecef);
    let alt_km = (ecef[0].powi(2) + ecef[1].powi(2) + ecef[2].powi(2)).sqrt() - 6371.0;
    Some(SatPos {
        name: s.name.clone(),
        norad: s.norad,
        az,
        el,
        range_km,
        alt_km,
        az_rate: 0.0,
        el_rate: 0.0,
        trail: Vec::new(),
    })
}

/// Greenwich mean sidereal time (radians) for a UTC instant.
fn gmst(t: DateTime<Utc>) -> f64 {
    let jd =
        t.timestamp() as f64 / 86400.0 + t.timestamp_subsec_nanos() as f64 / 86400e9 + 2440587.5;
    let d = jd - 2451545.0;
    let centuries = d / 36525.0;
    let deg = 280.460_618_37 + 360.985_647_366_29 * d + 0.000_387_933 * centuries * centuries;
    deg.rem_euclid(360.0).to_radians()
}

fn teme_to_ecef(r: [f64; 3], t: DateTime<Utc>) -> [f64; 3] {
    let g = gmst(t);
    let (s, c) = g.sin_cos();
    [c * r[0] + s * r[1], -s * r[0] + c * r[1], r[2]]
}

fn observer_ecef(o: &Observer) -> [f64; 3] {
    // WGS84
    let a = 6378.137;
    let f = 1.0 / 298.257_223_563;
    let e2 = f * (2.0 - f);
    let (lat, lon) = (o.lat.to_radians(), o.lon.to_radians());
    let n = a / (1.0 - e2 * lat.sin().powi(2)).sqrt();
    [
        (n + o.alt_km) * lat.cos() * lon.cos(),
        (n + o.alt_km) * lat.cos() * lon.sin(),
        (n * (1.0 - e2) + o.alt_km) * lat.sin(),
    ]
}

/// Azimuth (degrees from north, clockwise), elevation (degrees), range (km).
fn look_angles(o: &Observer, sat: [f64; 3]) -> (f64, f64, f64) {
    let obs = observer_ecef(o);
    let d = [sat[0] - obs[0], sat[1] - obs[1], sat[2] - obs[2]];
    let (lat, lon) = (o.lat.to_radians(), o.lon.to_radians());
    let e = -lon.sin() * d[0] + lon.cos() * d[1];
    let n = -lat.sin() * lon.cos() * d[0] - lat.sin() * lon.sin() * d[1] + lat.cos() * d[2];
    let u = lat.cos() * lon.cos() * d[0] + lat.cos() * lon.sin() * d[1] + lat.sin() * d[2];
    let range = (e * e + n * n + u * u).sqrt();
    (
        e.atan2(n).to_degrees().rem_euclid(360.0),
        u.atan2((e * e + n * n).sqrt()).to_degrees(),
        range,
    )
}

/// Sky direction (az, el) of an obstruction-map cell. The map is a polar plot with the zenith in
/// the centre, north up and east to the right, out to `max_theta_deg` from the zenith.
pub fn cell_direction(map: &ObstructionMap, row: usize, col: usize) -> Option<(f64, f64)> {
    let cx = (map.cols as f64 - 1.0) / 2.0;
    let cy = (map.rows as f64 - 1.0) / 2.0;
    let x = (col as f64 - cx) / cx;
    let y = (cy - row as f64) / cy;
    let r = (x * x + y * y).sqrt();
    if r > 1.0 {
        return None;
    }
    let theta = r * map.max_theta_deg as f64;
    Some((x.atan2(y).to_degrees().rem_euclid(360.0), 90.0 - theta))
}

/// Angle (degrees) between two sky directions.
fn separation(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (az1, el1, az2, el2) = (
        a.0.to_radians(),
        a.1.to_radians(),
        b.0.to_radians(),
        b.1.to_radians(),
    );
    let c = el1.sin() * el2.sin() + el1.cos() * el2.cos() * (az1 - az2).cos();
    c.clamp(-1.0, 1.0).acos().to_degrees()
}

fn match_serving(
    sats: &[Sat],
    obs: &Observer,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    before: &ObstructionMap,
    after: &ObstructionMap,
) -> (usize, Option<Serving>) {
    if before.snr.len() != after.snr.len() || before.rows != after.rows {
        return (0, None);
    }
    let cells: Vec<(f64, f64)> = (0..after.snr.len())
        .filter(|&i| after.snr[i] >= 0.0 && (after.snr[i] - before.snr[i]).abs() > 1e-6)
        .filter_map(|i| cell_direction(after, i / after.cols, i % after.cols))
        .collect();
    log::debug!("sky: {} map cells changed during the slot", cells.len());
    (cells.len(), best_match(sats, obs, from, to, &cells))
}

fn best_match(
    sats: &[Sat],
    obs: &Observer,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    cells: &[(f64, f64)],
) -> Option<Serving> {
    if cells.len() < 3 {
        return None;
    }
    let secs = (to - from).num_seconds().clamp(1, 30);
    let mut best: Option<(f64, &Sat)> = None;
    for s in sats {
        // Quick reject: must be well above the horizon mid-slot.
        let mid = from + chrono::Duration::seconds(secs / 2);
        let Some(p) = position(s, obs, mid) else {
            continue;
        };
        if p.el < MIN_USABLE_EL - 5.0 {
            continue;
        }
        let track: Vec<(f64, f64)> = (0..=secs)
            .filter_map(|k| position(s, obs, from + chrono::Duration::seconds(k)))
            .map(|p| (p.az, p.el))
            .collect();
        let mut d: Vec<f64> = cells
            .iter()
            .map(|c| {
                track
                    .iter()
                    .map(|t| separation(*c, *t))
                    .fold(f64::MAX, f64::min)
            })
            .collect();
        d.sort_by(|a, b| a.total_cmp(b));
        let fit = d[d.len() / 2];
        if best.is_none_or(|(f, _)| fit < f) {
            best = Some((fit, s));
        }
    }
    let (fit, s) = best?;
    // A poor fit means the change wasn't a satellite track (or orientation is off): no match.
    if fit >= 3.0 {
        return None;
    }
    Some(Serving {
        sat: position(s, obs, Utc::now())?,
        fit_deg: fit,
        slot_start: from,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn look_angles_overhead() {
        let o = Observer {
            lat: 10.0,
            lon: 80.0,
            alt_km: 0.0,
        };
        let mut up = observer_ecef(&o);
        let r = (up[0].powi(2) + up[1].powi(2) + up[2].powi(2)).sqrt();
        for v in &mut up {
            *v *= (r + 550.0) / r;
        }
        let (_, el, range) = look_angles(&o, up);
        assert!(el > 89.5, "{el}");
        assert!((range - 550.0).abs() < 1.0, "{range}");
    }

    #[test]
    fn cell_directions() {
        let map = ObstructionMap {
            rows: 5,
            cols: 5,
            snr: vec![0.0; 25],
            max_theta_deg: 80.0,
        };
        assert_eq!(cell_direction(&map, 2, 2), Some((0.0, 90.0)));
        let (az, el) = cell_direction(&map, 0, 2).unwrap(); // top edge: north, 10° up
        assert!((az - 0.0).abs() < 1e-9 && (el - 10.0).abs() < 1e-9);
        let (az, _) = cell_direction(&map, 2, 4).unwrap(); // right edge: east
        assert!((az - 90.0).abs() < 1e-9);
        assert_eq!(cell_direction(&map, 0, 0), None); // corner is outside the circle
    }

    #[test]
    fn parses_celestrak_omm() {
        let json = r#"[{"OBJECT_NAME":"STARLINK-38128","OBJECT_ID":"2026-160A","EPOCH":"2026-11-30T05:15:41.999990",
            "MEAN_MOTION":15.30451959,"ECCENTRICITY":0.0003285,"INCLINATION":70.0012,"RA_OF_ASC_NODE":6.9282,
            "ARG_OF_PERICENTER":270.9847,"MEAN_ANOMALY":215.0405,"EPHEMERIS_TYPE":0,"CLASSIFICATION_TYPE":"C",
            "NORAD_CAT_ID":100001,"ELEMENT_SET_NO":334,"REV_AT_EPOCH":1,"BSTAR":-0.0015653,
            "MEAN_MOTION_DOT":-0.00046192,"MEAN_MOTION_DDOT":0,"RMS":"0.192","DATA_SOURCE":"SpaceX-E"}]"#;
        let sats = parse_catalog(json).unwrap();
        assert_eq!(sats.len(), 1);
        assert_eq!(sats[0].norad, 100001);
        let p = position(
            &sats[0],
            &Observer {
                lat: 0.0,
                lon: 0.0,
                alt_km: 0.0,
            },
            sats[0].elements.datetime.and_utc(),
        )
        .unwrap();
        assert!(p.alt_km > 300.0 && p.alt_km < 700.0, "{}", p.alt_km);
    }
}
