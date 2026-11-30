//! "Where's the loss?": pings every hop between this computer and the internet (router, dish,
//! Starlink PoP, 1.1.1.1) so a dropped packet can be blamed on the LAN, the satellite link or the
//! wider internet. Also tracks loss by second within Starlink's 15 s scheduling slot, since
//! satellite reschedules (at :12, :27, :42 and :57 past the minute) cause a large share of loss.

use std::{
    collections::VecDeque,
    net::Ipv4Addr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use chrono::Utc;

/// Seconds of per-second history kept per hop.
pub const KEEP_S: usize = 900;
const TIMEOUT: Duration = Duration::from_millis(1000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hop {
    Router,
    Dish,
    Pop,
    Internet,
}

impl Hop {
    pub fn label(self) -> &'static str {
        match self {
            Hop::Router => "Router",
            Hop::Dish => "Dish",
            Hop::Pop => "Starlink PoP",
            Hop::Internet => "Internet",
        }
    }
}

/// One second of pings to one hop.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sec {
    /// Unix seconds.
    pub t: i64,
    pub sent: u16,
    pub lost: u16,
    pub rtt_sum_ms: f32,
    pub rtt_max_ms: f32,
}

impl Sec {
    pub fn lost_any(&self) -> bool {
        self.lost > 0
    }
    pub fn avg_ms(&self) -> Option<f32> {
        let ok = self.sent - self.lost;
        (ok > 0).then(|| self.rtt_sum_ms / ok as f32)
    }
}

#[derive(Clone, Debug)]
pub struct HopData {
    pub hop: Hop,
    pub addr: Ipv4Addr,
    pub secs: VecDeque<Sec>,
}

/// Pings to the PoP every 20 ms around one satellite reschedule.
#[derive(Clone, Debug)]
pub struct Burst {
    /// Unix second of the reschedule (offset 0).
    pub slot_t: i64,
    /// (ms relative to the reschedule, RTT in ms or `None` if lost)
    pub probes: Vec<(i32, Option<f32>)>,
}

pub const BURST_FROM_MS: i32 = -500;
pub const BURST_TO_MS: i32 = 1000;
pub const BURST_STEP_MS: i32 = 20;
const BURST_KEEP: usize = 240;

pub struct Pinger {
    hops: Mutex<Vec<HopData>>,
    /// How the PoP is measured (see [`Probe`]).
    pop_probe: Mutex<Probe>,
    bursts: Mutex<VecDeque<Burst>>,
    /// Ping local hops 5x a second (dashboard open) instead of once.
    pub fast: AtomicBool,
}

impl Pinger {
    pub fn start() -> Arc<Self> {
        let router = netdev::get_default_gateway()
            .ok()
            .and_then(|g| g.ipv4.first().copied())
            .unwrap_or(Ipv4Addr::new(192, 168, 1, 1));
        let targets = [
            (Hop::Router, router),
            (Hop::Dish, Ipv4Addr::new(192, 168, 100, 1)),
            // Starlink's carrier-grade NAT gateway: the first hop past the satellite link.
            (Hop::Pop, Ipv4Addr::new(100, 64, 0, 1)),
            (Hop::Internet, Ipv4Addr::new(1, 1, 1, 1)),
        ];
        let pinger = Arc::new(Self {
            hops: Mutex::new(
                targets
                    .iter()
                    .map(|&(hop, addr)| HopData {
                        hop,
                        addr,
                        secs: VecDeque::new(),
                    })
                    .collect(),
            ),
            bursts: Mutex::new(VecDeque::new()),
            pop_probe: Mutex::new(Probe::Echo(targets[2].1)),
            fast: AtomicBool::new(false),
        });
        let p = pinger.clone();
        std::thread::Builder::new()
            .name("ping-bursts".into())
            .spawn(move || p.run_bursts())
            .ok();
        log::info!("pinging router {router}, dish, PoP and 1.1.1.1");
        for (i, &(hop, addr)) in targets.iter().enumerate() {
            let p = pinger.clone();
            std::thread::Builder::new()
                .name(format!("ping-{}", hop.label()))
                .spawn(move || p.run(i, addr))
                .ok();
        }
        pinger
    }

    /// A pinger that doesn't ping, holding `hops` and `bursts` (demo mode).
    pub fn with_data(hops: Vec<HopData>, bursts: Vec<Burst>) -> Arc<Self> {
        Arc::new(Self {
            hops: Mutex::new(hops),
            bursts: Mutex::new(bursts.into()),
            pop_probe: Mutex::new(Probe::Echo(Ipv4Addr::new(100, 64, 0, 1))),
            fast: AtomicBool::new(false),
        })
    }

    pub fn bursts(&self) -> Vec<Burst> {
        self.bursts
            .lock()
            .map(|b| b.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// While `fast`, probes the PoP every 20 ms around each reschedule (:12, :27, :42, :57).
    fn run_bursts(&self) {
        const WORKERS: usize = 8;
        loop {
            if !self.fast.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            // Next reschedule at least 1 s away.
            let now_ms = Utc::now().timestamp_millis();
            let now_s = now_ms.div_euclid(1000);
            let mut slot_t = now_s + 1;
            while slot_offset(slot_t) != 0 {
                slot_t += 1;
            }
            let start_ms = slot_t * 1000 + BURST_FROM_MS as i64;
            if start_ms - now_ms > 0 {
                std::thread::sleep(Duration::from_millis((start_ms - now_ms) as u64));
            }
            let pop = self.pop_probe();
            let offsets: Vec<i32> = (BURST_FROM_MS..=BURST_TO_MS)
                .step_by(BURST_STEP_MS as usize)
                .collect();
            let results = Mutex::new(Vec::with_capacity(offsets.len()));
            std::thread::scope(|scope| {
                for w in 0..WORKERS {
                    let offsets = &offsets;
                    let results = &results;
                    scope.spawn(move || {
                        let Ok(mut icmp) = Icmp::new() else { return };
                        for &off in offsets.iter().skip(w).step_by(WORKERS) {
                            let at = slot_t * 1000 + off as i64;
                            let wait = at - Utc::now().timestamp_millis();
                            if wait > 0 {
                                std::thread::sleep(Duration::from_millis(wait as u64));
                            } else if wait < -(BURST_STEP_MS as i64) {
                                continue; // fell behind; skip rather than skew the timing
                            }
                            let rtt = icmp
                                .probe(pop, Duration::from_millis(400))
                                .ok()
                                .map(|r| r.map(|d| d.as_secs_f32() * 1000.0));
                            if let Some(rtt) = rtt
                                && let Ok(mut r) = results.lock()
                            {
                                r.push((off, rtt));
                            }
                        }
                    });
                }
            });
            let mut probes = results.into_inner().unwrap_or_default();
            probes.sort_by_key(|p| p.0);
            if probes.iter().any(|p| p.1.is_some())
                && let Ok(mut b) = self.bursts.lock()
            {
                b.push_back(Burst { slot_t, probes });
                while b.len() > BURST_KEEP {
                    b.pop_front();
                }
            }
        }
    }

    fn pop_probe(&self) -> Probe {
        self.pop_probe
            .lock()
            .map(|p| *p)
            .unwrap_or(Probe::Echo(Ipv4Addr::new(100, 64, 0, 1)))
    }

    pub fn snapshot(&self) -> Vec<HopData> {
        self.hops.lock().map(|h| h.clone()).unwrap_or_default()
    }

    fn record(&self, i: usize, rtt: Option<Duration>) {
        let t = Utc::now().timestamp();
        let Ok(mut hops) = self.hops.lock() else {
            return;
        };
        let secs = &mut hops[i].secs;
        if secs.back().is_none_or(|s| s.t != t) {
            secs.push_back(Sec {
                t,
                ..Default::default()
            });
            while secs.len() > KEEP_S {
                secs.pop_front();
            }
        }
        let s = secs.back_mut().expect("just pushed");
        s.sent += 1;
        match rtt {
            Some(d) => {
                let ms = d.as_secs_f32() * 1000.0;
                s.rtt_sum_ms += ms;
                s.rtt_max_ms = s.rtt_max_ms.max(ms);
            }
            None => s.lost += 1,
        }
    }

    fn run(&self, i: usize, addr: Ipv4Addr) {
        let mut icmp = match Icmp::new() {
            Ok(icmp) => icmp,
            Err(e) => return log::warn!("can't ping {addr}: {e}"),
        };
        let is_pop = self.hops.lock().is_ok_and(|h| h[i].hop == Hop::Pop);
        let mut failures = 0u32;
        // PoP: consecutive probes without a reply, and when we last looked for it by TTL.
        let mut silent = 0u32;
        let mut last_discovery: Option<Instant> = None;
        loop {
            let start = Instant::now();
            let interval = if self.fast.load(Ordering::Relaxed) {
                Duration::from_millis(200)
            } else {
                Duration::from_secs(1)
            };
            let probe = if is_pop {
                self.pop_probe()
            } else {
                Probe::Echo(addr)
            };
            match icmp.probe(probe, TIMEOUT) {
                Ok(rtt) => {
                    failures = 0;
                    self.record(i, rtt);
                    silent = if rtt.is_some() { 0 } else { silent + 1 };
                    // Starlink's gateway sometimes ignores pings but still reports TTL expiry
                    // (as traceroute shows): measure it that way instead.
                    if is_pop
                        && silent >= 5
                        && last_discovery.is_none_or(|t| t.elapsed() > Duration::from_secs(120))
                    {
                        last_discovery = Some(Instant::now());
                        if let Some(p @ Probe::Expire { hop, ttl, .. }) = discover_pop(&mut icmp)
                            && p != probe
                        {
                            log::info!(
                                "PoP {hop} doesn't answer pings; measuring it as hop {ttl} towards 1.1.1.1"
                            );
                            if let Ok(mut cur) = self.pop_probe.lock() {
                                *cur = p;
                            }
                            if let Ok(mut hops) = self.hops.lock() {
                                hops[i].addr = hop;
                            }
                            silent = 0;
                        }
                    }
                }
                Err(e) => {
                    failures += 1;
                    if failures == 1 {
                        log::warn!("ping {addr}: {e}");
                    }
                    // Not permitted / no network: try again later.
                    std::thread::sleep(Duration::from_secs(10));
                    continue;
                }
            }
            if let Some(rest) = interval.checked_sub(start.elapsed()) {
                std::thread::sleep(rest);
            }
        }
    }
}

// ── Analysis

#[derive(Clone, Copy, Debug, Default)]
pub struct Summary {
    pub sent: u32,
    pub lost: u32,
    pub p50_ms: f32,
    pub p95_ms: f32,
    pub max_ms: f32,
}

impl Summary {
    pub fn loss(&self) -> f64 {
        if self.sent == 0 {
            0.0
        } else {
            self.lost as f64 / self.sent as f64
        }
    }

    /// Got at least one reply (a hop that never answers is filtering pings, not losing them).
    pub fn answered(&self) -> bool {
        self.sent > self.lost
    }
}

/// Loss and RTT over the last `window_s` seconds.
pub fn summarize(secs: &VecDeque<Sec>, now: i64, window_s: i64) -> Summary {
    let recent: Vec<&Sec> = secs.iter().filter(|s| now - s.t < window_s).collect();
    let mut rtts: Vec<f32> = recent.iter().filter_map(|s| s.avg_ms()).collect();
    rtts.sort_by(|a, b| a.total_cmp(b));
    let pct = |q: f32| {
        rtts.get(((rtts.len() as f32 - 1.0) * q).round() as usize)
            .copied()
            .unwrap_or(0.0)
    };
    Summary {
        sent: recent.iter().map(|s| s.sent as u32).sum(),
        lost: recent.iter().map(|s| s.lost as u32).sum(),
        p50_ms: pct(0.5),
        p95_ms: pct(0.95),
        max_ms: recent.iter().map(|s| s.rtt_max_ms).fold(0.0, f32::max),
    }
}

/// Where a lost second to the internet went wrong: the first hop that also lost packets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blame {
    /// The router didn't answer either: Wi-Fi / LAN.
    Lan,
    /// Router fine, dish didn't answer: cable / router-dish link or the dish itself.
    Dish,
    /// Dish fine, PoP didn't answer: the satellite link.
    Satellite,
    /// PoP fine: past Starlink.
    Internet,
}

impl Blame {
    pub fn label(self) -> &'static str {
        match self {
            Blame::Lan => "your Wi-Fi / LAN",
            Blame::Dish => "the router–dish link",
            Blame::Satellite => "the satellite link",
            Blame::Internet => "past Starlink (internet)",
        }
    }
}

/// Seconds (within the window) in which the internet target lost packets, with the blame.
pub fn blame(hops: &[HopData], now: i64, window_s: i64) -> Vec<(i64, Blame)> {
    let find = |hop: Hop| hops.iter().find(|h| h.hop == hop);
    let lost_at = |hop: Hop, t: i64| {
        find(hop)
            .and_then(|h| h.secs.iter().find(|s| s.t == t))
            .is_some_and(|s| s.lost_any())
    };
    let Some(internet) = find(Hop::Internet) else {
        return Vec::new();
    };
    // A hop that hasn't answered at all in the window is filtering pings; don't blame it.
    let answers =
        |hop: Hop| find(hop).is_some_and(|h| summarize(&h.secs, now, window_s).answered());
    internet
        .secs
        .iter()
        .filter(|s| now - s.t < window_s && s.lost_any())
        .map(|s| {
            let b = if answers(Hop::Router) && lost_at(Hop::Router, s.t) {
                Blame::Lan
            } else if answers(Hop::Dish) && lost_at(Hop::Dish, s.t) {
                Blame::Dish
            } else if answers(Hop::Pop) && lost_at(Hop::Pop, s.t) {
                Blame::Satellite
            } else {
                Blame::Internet
            };
            (s.t, b)
        })
        .collect()
}

/// Position of a second within Starlink's 15 s slot; 0 is the reschedule (:12, :27, :42, :57).
pub fn slot_offset(t: i64) -> usize {
    (t - 12).rem_euclid(15) as usize
}

/// Per slot offset: (seconds with loss to the PoP, seconds measured).
pub fn loss_by_slot(secs: &VecDeque<Sec>) -> [(u32, u32); 15] {
    let mut out = [(0, 0); 15];
    for s in secs {
        let o = slot_offset(s.t);
        out[o].1 += 1;
        if s.lost_any() {
            out[o].0 += 1;
        }
    }
    out
}

// ── ICMP

/// How a hop is measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Probe {
    /// Ordinary echo request to the hop.
    Echo(Ipv4Addr),
    /// Echo towards `dest` with a TTL that expires at `hop`, which answers "time exceeded"
    /// (traceroute style). Used when the hop ignores echo requests.
    Expire {
        dest: Ipv4Addr,
        ttl: u8,
        hop: Ipv4Addr,
    },
}

impl Icmp {
    fn probe(&mut self, probe: Probe, timeout: Duration) -> std::io::Result<Option<Duration>> {
        match probe {
            Probe::Echo(addr) => self.ping(addr, timeout),
            Probe::Expire { dest, ttl, hop } => Ok(self
                .ping_ttl(dest, ttl, timeout)?
                .and_then(|(rtt, from)| (from == hop).then_some(rtt))),
        }
    }
}

/// Finds Starlink's carrier-grade NAT gateway (100.64.0.0/10) on the way to 1.1.1.1.
fn discover_pop(icmp: &mut Icmp) -> Option<Probe> {
    let dest = Ipv4Addr::new(1, 1, 1, 1);
    for ttl in 1..=6u8 {
        for _ in 0..2 {
            if let Ok(Some((_, from))) = icmp.ping_ttl(dest, ttl, Duration::from_millis(800)) {
                let o = from.octets();
                if o[0] == 100 && (64..128).contains(&o[1]) {
                    return Some(Probe::Expire {
                        dest,
                        ttl,
                        hop: from,
                    });
                }
                break;
            }
        }
    }
    None
}

#[cfg(windows)]
struct Icmp(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Icmp {
    fn new() -> std::io::Result<Self> {
        // IcmpSendEcho works without administrator rights.
        unsafe { windows::Win32::NetworkManagement::IpHelper::IcmpCreateFile() }
            .map(Self)
            .map_err(std::io::Error::other)
    }

    /// `Ok(None)` = no reply in time.
    fn ping(&mut self, addr: Ipv4Addr, timeout: Duration) -> std::io::Result<Option<Duration>> {
        use windows::Win32::NetworkManagement::IpHelper::{ICMP_ECHO_REPLY, IcmpSendEcho};
        let payload = [0x53u8; 32];
        let mut reply = [0u8; std::mem::size_of::<ICMP_ECHO_REPLY>() + 32 + 8 + 64];
        let start = Instant::now();
        let n = unsafe {
            IcmpSendEcho(
                self.0,
                u32::from_ne_bytes(addr.octets()),
                payload.as_ptr().cast(),
                payload.len() as u16,
                None,
                reply.as_mut_ptr().cast(),
                reply.len() as u32,
                timeout.as_millis() as u32,
            )
        };
        let elapsed = start.elapsed();
        if n == 0 {
            return Ok(None);
        }
        let r: ICMP_ECHO_REPLY = unsafe { std::ptr::read_unaligned(reply.as_ptr().cast()) };
        // IP_SUCCESS
        Ok((r.Status == 0).then_some(elapsed))
    }

    /// Echo with a limited TTL: `Some((rtt, router))` when a router reports that it expired.
    fn ping_ttl(
        &mut self,
        addr: Ipv4Addr,
        ttl: u8,
        timeout: Duration,
    ) -> std::io::Result<Option<(Duration, Ipv4Addr)>> {
        use windows::Win32::NetworkManagement::IpHelper::{
            ICMP_ECHO_REPLY, IP_OPTION_INFORMATION, IcmpSendEcho,
        };
        const IP_TTL_EXPIRED_TRANSIT: u32 = 11013;
        let payload = [0x53u8; 32];
        let mut reply = [0u8; std::mem::size_of::<ICMP_ECHO_REPLY>() + 32 + 8 + 64];
        let options = IP_OPTION_INFORMATION {
            Ttl: ttl,
            ..Default::default()
        };
        let start = Instant::now();
        let n = unsafe {
            IcmpSendEcho(
                self.0,
                u32::from_ne_bytes(addr.octets()),
                payload.as_ptr().cast(),
                payload.len() as u16,
                Some(&options),
                reply.as_mut_ptr().cast(),
                reply.len() as u32,
                timeout.as_millis() as u32,
            )
        };
        let elapsed = start.elapsed();
        if n == 0 {
            return Ok(None);
        }
        let r: ICMP_ECHO_REPLY = unsafe { std::ptr::read_unaligned(reply.as_ptr().cast()) };
        let from = Ipv4Addr::from(r.Address.to_ne_bytes());
        Ok((r.Status == IP_TTL_EXPIRED_TRANSIT).then_some((elapsed, from)))
    }
}

#[cfg(windows)]
impl Drop for Icmp {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::NetworkManagement::IpHelper::IcmpCloseHandle(self.0) };
    }
}

/// Unprivileged ICMP ("ping sockets"): allowed on macOS, and on Linux when the user's group is
/// in `net.ipv4.ping_group_range` (the default on current distributions).
#[cfg(unix)]
struct Icmp {
    socket: socket2::Socket,
    seq: u16,
}

#[cfg(unix)]
impl Icmp {
    fn new() -> std::io::Result<Self> {
        use socket2::{Domain, Protocol, Socket, Type};
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::ICMPV4))?;
        Ok(Self { socket, seq: 0 })
    }

    /// TTL-limited probes would need the socket error queue; not supported on unix.
    fn ping_ttl(
        &mut self,
        _: Ipv4Addr,
        _: u8,
        _: Duration,
    ) -> std::io::Result<Option<(Duration, Ipv4Addr)>> {
        Ok(None)
    }

    fn ping(&mut self, addr: Ipv4Addr, timeout: Duration) -> std::io::Result<Option<Duration>> {
        use std::mem::MaybeUninit;
        self.seq = self.seq.wrapping_add(1);
        let id = (std::process::id() & 0xffff) as u16;
        let mut packet = [0u8; 40];
        packet[0] = 8; // echo request
        packet[4..6].copy_from_slice(&id.to_be_bytes());
        packet[6..8].copy_from_slice(&self.seq.to_be_bytes());
        let sum = checksum(&packet);
        packet[2..4].copy_from_slice(&sum.to_be_bytes());

        let dest = std::net::SocketAddr::from((addr, 0));
        let start = Instant::now();
        self.socket.send_to(&packet, &dest.into())?;
        loop {
            let left = match timeout.checked_sub(start.elapsed()) {
                Some(d) if !d.is_zero() => d,
                _ => return Ok(None),
            };
            self.socket.set_read_timeout(Some(left))?;
            let mut buf = [MaybeUninit::<u8>::uninit(); 256];
            let (n, from) = match self.socket.recv_from(&mut buf) {
                Ok(v) => v,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None);
                }
                Err(e) => return Err(e),
            };
            let data: Vec<u8> = buf[..n]
                .iter()
                .map(|b| unsafe { b.assume_init() })
                .collect();
            // macOS includes the IP header; Linux doesn't.
            let icmp = if data.first().is_some_and(|b| b >> 4 == 4) {
                &data[((data[0] & 0x0f) as usize * 4).min(n)..]
            } else {
                &data[..]
            };
            let from_ok = from.as_socket_ipv4().is_some_and(|a| *a.ip() == addr);
            // Linux rewrites the identifier, so match on type and sequence only.
            if from_ok && icmp.len() >= 8 && icmp[0] == 0 && icmp[6..8] == self.seq.to_be_bytes() {
                return Ok(Some(start.elapsed()));
            }
        }
    }
}

#[cfg(unix)]
fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = data
        .chunks(2)
        .map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]) as u32)
        .sum();
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(hop: Hop, lost_at: &[i64]) -> HopData {
        HopData {
            hop,
            addr: Ipv4Addr::LOCALHOST,
            secs: (100..110)
                .map(|t| Sec {
                    t,
                    sent: 5,
                    lost: if lost_at.contains(&t) { 1 } else { 0 },
                    rtt_sum_ms: 4.0 * 40.0,
                    rtt_max_ms: 45.0,
                })
                .collect(),
        }
    }

    #[test]
    fn blames_first_failing_hop() {
        let hops = vec![
            secs(Hop::Router, &[101]),
            secs(Hop::Dish, &[101, 102]),
            secs(Hop::Pop, &[101, 102, 103]),
            secs(Hop::Internet, &[101, 102, 103, 104]),
        ];
        let b = blame(&hops, 110, 60);
        assert_eq!(
            b,
            vec![
                (101, Blame::Lan),
                (102, Blame::Dish),
                (103, Blame::Satellite),
                (104, Blame::Internet)
            ]
        );
    }

    #[test]
    fn summary_and_slots() {
        let h = secs(Hop::Pop, &[102]);
        let s = summarize(&h.secs, 110, 60);
        assert_eq!((s.sent, s.lost), (50, 1));
        assert!((s.loss() - 0.02).abs() < 1e-9);
        assert_eq!(s.max_ms, 45.0);
        assert_eq!(slot_offset(12), 0);
        assert_eq!(slot_offset(26), 14);
        assert_eq!(slot_offset(27), 0);
        assert_eq!(slot_offset(11), 14);
        let by = loss_by_slot(&h.secs);
        assert_eq!(by[slot_offset(102)], (1, 1));
    }

    #[cfg(unix)]
    #[test]
    fn icmp_checksum() {
        // Echo request, id 1, seq 1, no payload.
        assert_eq!(checksum(&[8, 0, 0, 0, 0, 1, 0, 1]), 0xf7fd);
    }
}
