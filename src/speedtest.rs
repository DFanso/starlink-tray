//! Speed test against Cloudflare's speed-test endpoints (the backend of speed.cloudflare.com).
//!
//! Ping is the median time-to-response of small requests on a warm connection (minus the
//! server's own processing time); download and upload run several parallel streams for a fixed
//! time and report the throughput after a short warm-up.

use std::{
    collections::VecDeque,
    io::Read,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

const BASE: &str = "https://speed.cloudflare.com";
const PINGS: usize = 12;
const STREAMS: usize = 4;
const PHASE_TIME: Duration = Duration::from_secs(8);
const WARMUP: Duration = Duration::from_millis(1500);
/// Download request sizes. Cloudflare rejects anything over 25 MB, and after heavy use it
/// rate-limits (HTTP 429) the larger sizes for a while, so step down when that happens.
const DOWN_CHUNKS: [u64; 3] = [25_000_000, 5_000_000, 1_000_000];
const UP_CHUNK: u64 = 8_000_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Ping,
    Download,
    Upload,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Ping => "Ping",
            Phase::Download => "Download",
            Phase::Upload => "Upload",
        }
    }
}

/// Live state of a running test, shared with the UI.
#[derive(Clone, Debug)]
pub struct Progress {
    pub phase: Phase,
    /// Current throughput of the running phase.
    pub mbps: f64,
    /// 0..1 over the whole test.
    pub fraction: f32,
    pub ping_ms: Option<f64>,
    pub down_mbps: Option<f64>,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            phase: Phase::Ping,
            mbps: 0.0,
            fraction: 0.0,
            ping_ms: None,
            down_mbps: None,
        }
    }
}

#[derive(Default)]
pub struct Run {
    pub progress: Mutex<Progress>,
    pub cancel: AtomicBool,
}

impl Run {
    pub fn snapshot(&self) -> Progress {
        self.progress.lock().map(|p| p.clone()).unwrap_or_default()
    }
    pub(crate) fn set(&self, f: impl FnOnce(&mut Progress)) {
        if let Ok(mut p) = self.progress.lock() {
            f(&mut p);
        }
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SpeedResult {
    pub at: DateTime<Local>,
    pub ping_ms: f64,
    pub jitter_ms: f64,
    pub down_mbps: f64,
    pub up_mbps: f64,
    /// Data used by the test, when known.
    pub bytes: Option<u64>,
    /// Cloudflare data centre (IATA code, e.g. "SIN"), or "Starlink router".
    pub server: Option<String>,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .build()
        .into()
}

pub fn run(run: &Run) -> Result<SpeedResult> {
    let total = AtomicU64::new(0);

    // ── Ping
    let agent = agent();
    let mut samples = Vec::new();
    let mut server = None;
    for i in 0..PINGS {
        if run.cancelled() {
            bail!("cancelled");
        }
        let start = Instant::now();
        let Ok(mut resp) = agent.get(format!("{BASE}/__down?bytes=0")).call() else {
            continue;
        };
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        let _ = resp.body_mut().as_reader().read_to_end(&mut Vec::new());
        let headers = resp.headers();
        // The first request includes connection set-up.
        if i > 0 {
            let server_ms = headers
                .get("server-timing")
                .and_then(|v| v.to_str().ok())
                .and_then(server_timing_ms)
                .unwrap_or(0.0);
            samples.push((elapsed - server_ms).max(0.0));
        }
        if server.is_none() {
            server = headers
                .get("cf-ray")
                .and_then(|v| v.to_str().ok())
                .and_then(|r| r.rsplit_once('-'))
                .map(|(_, colo)| colo.to_string());
        }
        run.set(|p| p.fraction = 0.1 * (i + 1) as f32 / PINGS as f32);
    }
    if samples.is_empty() {
        bail!("couldn't reach speed.cloudflare.com");
    }
    let ping_ms = median(&samples);
    let jitter_ms = jitter(&samples);
    run.set(|p| p.ping_ms = Some(ping_ms));

    // ── Download / upload
    let down_mbps = transfer(run, Phase::Download, 0.1, 0.55, &total)?;
    run.set(|p| p.down_mbps = Some(down_mbps));
    let up_mbps = transfer(run, Phase::Upload, 0.55, 1.0, &total)?;

    Ok(SpeedResult {
        at: Local::now(),
        ping_ms,
        jitter_ms,
        down_mbps,
        up_mbps,
        bytes: Some(total.load(Ordering::Relaxed)),
        server,
    })
}

/// Runs `STREAMS` parallel transfers for `PHASE_TIME`; returns Mbps measured after `WARMUP`.
fn transfer(run: &Run, phase: Phase, from: f32, to: f32, total: &AtomicU64) -> Result<f64> {
    run.set(|p| {
        p.phase = phase;
        p.mbps = 0.0;
    });
    let bytes = AtomicU64::new(0);
    let start = Instant::now();
    let deadline = start + PHASE_TIME;
    let done = || Instant::now() >= deadline || run.cancelled();

    // Index into DOWN_CHUNKS; past the end means even the smallest size is rate-limited.
    let chunk = std::sync::atomic::AtomicUsize::new(0);
    let limited = || chunk.load(Ordering::Relaxed) >= DOWN_CHUNKS.len();
    let done = || done() || limited();

    let mut at_warmup = None;
    std::thread::scope(|s| {
        for _ in 0..STREAMS {
            s.spawn(|| {
                let agent = agent();
                while !done() {
                    let result = match phase {
                        Phase::Download => {
                            let i = chunk.load(Ordering::Relaxed);
                            let r = download_once(
                                &agent,
                                DOWN_CHUNKS[i.min(DOWN_CHUNKS.len() - 1)],
                                &bytes,
                                &done,
                            );
                            if let Err(Fail::RateLimited) = r {
                                let _ = chunk.compare_exchange(
                                    i,
                                    i + 1,
                                    Ordering::Relaxed,
                                    Ordering::Relaxed,
                                );
                            }
                            r
                        }
                        _ => upload_once(&agent, &bytes, &done),
                    };
                    if result.is_err() && !done() {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
            });
        }

        // Sample throughput for the UI while the streams run.
        let mut window: VecDeque<(Instant, u64)> = VecDeque::new();
        while !done() {
            std::thread::sleep(Duration::from_millis(200));
            let now = Instant::now();
            let b = bytes.load(Ordering::Relaxed);
            if at_warmup.is_none() && now - start >= WARMUP {
                at_warmup = Some((now, b));
            }
            window.push_back((now, b));
            while window.len() > 2 && now - window[0].0 > Duration::from_secs(1) {
                window.pop_front();
            }
            let (t0, b0) = window[0];
            let secs = (now - t0).as_secs_f64();
            let mbps = if secs > 0.0 { mbps(b - b0, secs) } else { 0.0 };
            let f = from
                + (to - from) * ((now - start).as_secs_f32() / PHASE_TIME.as_secs_f32()).min(1.0);
            run.set(|p| {
                p.mbps = mbps;
                p.fraction = f;
            });
        }
    });
    if run.cancelled() {
        bail!("cancelled");
    }

    let end = Instant::now();
    let b = bytes.load(Ordering::Relaxed);
    total.fetch_add(b, Ordering::Relaxed);
    if limited() {
        bail!("Cloudflare is rate-limiting this connection; try again in a while");
    }
    if b == 0 {
        bail!(
            "{} failed: no data transferred",
            phase.label().to_lowercase()
        );
    }
    let (t0, b0) = at_warmup.unwrap_or((start, 0));
    Ok(mbps(b - b0, (end - t0).as_secs_f64()))
}

enum Fail {
    RateLimited,
    Other,
}

fn download_once(
    agent: &ureq::Agent,
    size: u64,
    bytes: &AtomicU64,
    done: &dyn Fn() -> bool,
) -> Result<(), Fail> {
    let resp = match agent.get(format!("{BASE}/__down?bytes={size}")).call() {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(429)) => return Err(Fail::RateLimited),
        Err(_) => return Err(Fail::Other),
    };
    let mut reader = resp.into_body().into_reader();
    let mut buf = vec![0u8; 64 * 1024];
    while !done() {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                bytes.fetch_add(n as u64, Ordering::Relaxed);
            }
            Err(_) => return Err(Fail::Other),
        }
    }
    Ok(())
}

fn upload_once(
    agent: &ureq::Agent,
    bytes: &AtomicU64,
    done: &dyn Fn() -> bool,
) -> Result<(), Fail> {
    struct Body<'a> {
        left: u64,
        bytes: &'a AtomicU64,
        done: &'a dyn Fn() -> bool,
    }
    impl Read for Body<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.left == 0 || (self.done)() {
                return Ok(0);
            }
            let n = buf.len().min(64 * 1024).min(self.left as usize);
            buf[..n].fill(0);
            self.left -= n as u64;
            self.bytes.fetch_add(n as u64, Ordering::Relaxed);
            Ok(n)
        }
    }
    let mut body = Body {
        left: UP_CHUNK,
        bytes,
        done,
    };
    agent
        .post(format!("{BASE}/__up"))
        .header("content-type", "application/octet-stream")
        .send(ureq::SendBody::from_reader(&mut body))
        .map(|mut r| {
            let _ = r.body_mut().as_reader().read_to_end(&mut Vec::new());
        })
        .map_err(|_| Fail::Other)
}

fn mbps(bytes: u64, secs: f64) -> f64 {
    if secs <= 0.0 {
        0.0
    } else {
        bytes as f64 * 8.0 / secs / 1e6
    }
}

/// Server processing time from a `Server-Timing` header (sum of all `dur=` values, ms).
fn server_timing_ms(header: &str) -> Option<f64> {
    let durs: Vec<f64> = header
        .split(',')
        .filter_map(|metric| {
            let rest = &metric[metric.find("dur=")? + 4..];
            let end = rest
                .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                .unwrap_or(rest.len());
            rest[..end].parse().ok()
        })
        .collect();
    (!durs.is_empty()).then(|| durs.iter().sum())
}

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    if n % 2 == 1 {
        s[n / 2]
    } else {
        (s[n / 2 - 1] + s[n / 2]) / 2.0
    }
}

/// Mean absolute difference between consecutive samples.
fn jitter(v: &[f64]) -> f64 {
    if v.len() < 2 {
        return 0.0;
    }
    v.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (v.len() - 1) as f64
}

/// "123 Mbps", "45.6 Mbps", "1.23 Gbps".
pub fn fmt_mbps(v: f64) -> String {
    if v >= 1000.0 {
        format!("{:.2} Gbps", v / 1000.0)
    } else if v >= 100.0 {
        format!("{v:.0} Mbps")
    } else {
        format!("{v:.1} Mbps")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_server_timing() {
        assert_eq!(
            server_timing_ms("cfSpeedEdge;dur=4, cfSpeedWorker;dur=24"),
            Some(28.0)
        );
        assert_eq!(server_timing_ms("x;dur=1.5"), Some(1.5));
        assert_eq!(server_timing_ms("cfL4;desc=\"?proto=TCP\""), None);
    }

    #[test]
    fn stats() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
        assert_eq!(jitter(&[10.0, 12.0, 11.0]), 1.5);
        assert_eq!(mbps(1_000_000, 1.0), 8.0);
        assert_eq!(fmt_mbps(1234.0), "1.23 Gbps");
        assert_eq!(fmt_mbps(146.2), "146 Mbps");
        assert_eq!(fmt_mbps(11.62), "11.6 Mbps");
    }

    /// Hits the network: `cargo test --release -- --ignored live --nocapture`
    #[test]
    #[ignore]
    fn live() {
        let r = run(&Run::default()).unwrap();
        println!("{r:#?}");
        assert!(r.down_mbps > 0.0 && r.up_mbps > 0.0);
    }
}
