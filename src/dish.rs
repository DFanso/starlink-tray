//! The dish's local gRPC API (`192.168.100.1:9200`), reachable from any device on the Starlink
//! network without signing in. It reports once a second, unlike the account API's telemetry.
//!
//! Only the handful of messages and fields used here are declared, by hand, with the tags the
//! dish reports through gRPC server reflection. Unknown fields are skipped by prost.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context as _, Result, bail};
use chrono::{DateTime, TimeZone as _, Utc};

pub const ADDR: &str = "http://192.168.100.1:9200";
/// The Starlink router's API (same service), which can run Starlink's own speed test.
pub const ROUTER_ADDR: &str = "http://192.168.1.1:9000";

mod pb {
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Empty {}

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Request {
        #[prost(oneof = "request::Kind", tags = "1004, 1007, 1027, 1028, 2008, 2017")]
        pub kind: Option<request::Kind>,
    }
    pub mod request {
        #[derive(Clone, PartialEq, prost::Oneof)]
        pub enum Kind {
            #[prost(message, tag = "1004")]
            GetStatus(super::Empty),
            #[prost(message, tag = "1007")]
            GetHistory(super::Empty),
            #[prost(message, tag = "1027")]
            StartSpeedtest(super::Empty),
            #[prost(message, tag = "1028")]
            GetSpeedtestStatus(super::Empty),
            #[prost(message, tag = "2008")]
            DishGetObstructionMap(super::Empty),
            #[prost(message, tag = "2017")]
            DishClearObstructionMap(super::Empty),
        }
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Response {
        #[prost(oneof = "response::Kind", tags = "1027, 1028, 2004, 2006, 2008, 2015")]
        pub kind: Option<response::Kind>,
    }
    pub mod response {
        #[derive(Clone, PartialEq, prost::Oneof)]
        pub enum Kind {
            #[prost(message, tag = "1027")]
            StartSpeedtest(super::Empty),
            #[prost(message, tag = "1028")]
            GetSpeedtestStatus(super::GetSpeedtestStatusResponse),
            #[prost(message, tag = "2004")]
            DishGetStatus(super::DishGetStatusResponse),
            #[prost(message, tag = "2006")]
            DishGetHistory(super::DishGetHistoryResponse),
            #[prost(message, tag = "2008")]
            DishGetObstructionMap(super::DishGetObstructionMapResponse),
            #[prost(message, tag = "2015")]
            DishClearObstructionMap(super::Empty),
        }
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct GetSpeedtestStatusResponse {
        #[prost(message, optional, tag = "1")]
        pub status: Option<SpeedtestStatus>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct SpeedtestStatus {
        #[prost(bool, tag = "1")]
        pub running: bool,
        #[prost(uint32, tag = "2")]
        pub id: u32,
        #[prost(message, optional, tag = "1000")]
        pub up: Option<SpeedtestDirection>,
        #[prost(message, optional, tag = "1001")]
        pub down: Option<SpeedtestDirection>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct SpeedtestDirection {
        #[prost(float, repeated, tag = "1")]
        pub throughputs_mbps: Vec<f32>,
        #[prost(int32, tag = "2")]
        pub err: i32,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct DeviceInfo {
        #[prost(string, tag = "1")]
        pub id: String,
        #[prost(string, tag = "2")]
        pub hardware_version: String,
        #[prost(string, tag = "3")]
        pub software_version: String,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct DeviceState {
        #[prost(uint64, tag = "1")]
        pub uptime_s: u64,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ObstructionStats {
        #[prost(float, tag = "1")]
        pub fraction_obstructed: f32,
        #[prost(bool, tag = "5")]
        pub currently_obstructed: bool,
        #[prost(float, tag = "9")]
        pub time_obstructed: f32,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Alerts {
        #[prost(bool, tag = "1")]
        pub motors_stuck: bool,
        #[prost(bool, tag = "2")]
        pub thermal_shutdown: bool,
        #[prost(bool, tag = "3")]
        pub thermal_throttle: bool,
        #[prost(bool, tag = "4")]
        pub unexpected_location: bool,
        #[prost(bool, tag = "5")]
        pub mast_not_near_vertical: bool,
        #[prost(bool, tag = "6")]
        pub slow_ethernet_speeds: bool,
        #[prost(bool, tag = "10")]
        pub power_supply_thermal_throttle: bool,
        #[prost(bool, tag = "17")]
        pub lower_signal_than_predicted: bool,
        #[prost(bool, tag = "18")]
        pub slow_ethernet_speeds_100: bool,
        #[prost(bool, tag = "20")]
        pub dish_water_detected: bool,
        #[prost(bool, tag = "21")]
        pub router_water_detected: bool,
        #[prost(bool, tag = "23")]
        pub no_ethernet_link: bool,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Outage {
        #[prost(int32, tag = "1")]
        pub cause: i32,
        /// GPS time.
        #[prost(int64, tag = "2")]
        pub start_timestamp_ns: i64,
        #[prost(uint64, tag = "3")]
        pub duration_ns: u64,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct GpsStats {
        #[prost(bool, tag = "1")]
        pub gps_valid: bool,
        #[prost(uint32, tag = "2")]
        pub gps_sats: u32,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct DishGetStatusResponse {
        #[prost(message, optional, tag = "1")]
        pub device_info: Option<DeviceInfo>,
        #[prost(message, optional, tag = "2")]
        pub device_state: Option<DeviceState>,
        #[prost(float, tag = "1003")]
        pub pop_ping_drop_rate: f32,
        #[prost(message, optional, tag = "1004")]
        pub obstruction_stats: Option<ObstructionStats>,
        #[prost(message, optional, tag = "1005")]
        pub alerts: Option<Alerts>,
        #[prost(float, tag = "1007")]
        pub downlink_throughput_bps: f32,
        #[prost(float, tag = "1008")]
        pub uplink_throughput_bps: f32,
        #[prost(float, tag = "1009")]
        pub pop_ping_latency_ms: f32,
        #[prost(float, tag = "1011")]
        pub boresight_azimuth_deg: f32,
        #[prost(float, tag = "1012")]
        pub boresight_elevation_deg: f32,
        #[prost(message, optional, tag = "1014")]
        pub outage: Option<Outage>,
        #[prost(message, optional, tag = "1015")]
        pub gps_stats: Option<GpsStats>,
        #[prost(int32, tag = "1016")]
        pub eth_speed_mbps: i32,
        #[prost(bool, tag = "1018")]
        pub is_snr_above_noise_floor: bool,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct DishGetHistoryResponse {
        #[prost(uint64, tag = "1")]
        pub current: u64,
        #[prost(float, repeated, tag = "1001")]
        pub pop_ping_drop_rate: Vec<f32>,
        #[prost(float, repeated, tag = "1002")]
        pub pop_ping_latency_ms: Vec<f32>,
        #[prost(float, repeated, tag = "1003")]
        pub downlink_throughput_bps: Vec<f32>,
        #[prost(float, repeated, tag = "1004")]
        pub uplink_throughput_bps: Vec<f32>,
        #[prost(message, repeated, tag = "1009")]
        pub outages: Vec<Outage>,
        #[prost(float, repeated, tag = "1010")]
        pub power_in: Vec<f32>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct DishGetObstructionMapResponse {
        #[prost(uint32, tag = "1")]
        pub num_rows: u32,
        #[prost(uint32, tag = "2")]
        pub num_cols: u32,
        #[prost(float, repeated, tag = "3")]
        pub snr: Vec<f32>,
        #[prost(float, tag = "5")]
        pub max_theta_deg: f32,
    }
}

/// Live dish status (one `get_status` call).
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub at: Option<DateTime<Utc>>,
    pub hardware: String,
    pub software: String,
    pub uptime_s: u64,
    pub down_mbps: f64,
    pub up_mbps: f64,
    /// Round trip to the Starlink PoP. `None` while there's no connection.
    pub latency_ms: Option<f64>,
    /// 0..1
    pub ping_drop: f64,
    /// Fraction (0..1) of the sky the dish sees as obstructed.
    pub fraction_obstructed: f64,
    pub currently_obstructed: bool,
    pub boresight_az: f64,
    pub boresight_el: f64,
    pub alerts: Vec<String>,
    /// Cause of the current outage, if any.
    pub outage: Option<String>,
    pub eth_speed_mbps: i32,
    pub gps_sats: u32,
    pub gps_valid: bool,
    pub snr_ok: bool,
}

#[derive(Clone, Debug)]
pub struct Outage {
    pub cause: String,
    pub start: DateTime<Utc>,
    pub duration_s: f64,
}

/// The last 15 minutes, oldest first, one sample per second.
#[derive(Clone, Debug, Default)]
pub struct History {
    pub latency_ms: Vec<f32>,
    pub ping_drop: Vec<f32>,
    pub down_mbps: Vec<f32>,
    pub up_mbps: Vec<f32>,
    /// Power draw, W.
    pub power_w: Vec<f32>,
    /// Recent outages, newest last.
    pub outages: Vec<Outage>,
}

#[derive(Clone, Debug, Default)]
pub struct ObstructionMap {
    pub rows: usize,
    pub cols: usize,
    /// Row-major; -1 = no data, 0 = obstructed … 1 = clear. Polar projection with the zenith in
    /// the centre and north up, out to `max_theta_deg` from the zenith.
    pub snr: Vec<f32>,
    pub max_theta_deg: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Data {
    pub status: Option<Status>,
    pub history: Option<History>,
    pub map: Option<ObstructionMap>,
    /// Obstruction maps taken at the start of the previous and the current 15 s slot.
    pub slot_pair: Option<(DateTime<Utc>, DateTime<Utc>, ObstructionMap, ObstructionMap)>,
    /// Last error talking to the dish (e.g. not on a Starlink network).
    pub error: Option<String>,
}

impl History {
    /// One row per second, oldest first; `end` is the time of the newest sample.
    pub fn to_csv(&self, end: DateTime<Utc>) -> String {
        let n = self.latency_ms.len();
        let mut csv = String::from("time,download_mbps,upload_mbps,latency_ms,ping_drop,power_w\n");
        for i in 0..n {
            let t = end - chrono::Duration::seconds((n - 1 - i) as i64);
            let get = |v: &Vec<f32>| v.get(i).copied().unwrap_or(0.0);
            csv.push_str(&format!(
                "{},{:.2},{:.2},{:.1},{:.3},{:.1}\n",
                t.with_timezone(&chrono::Local)
                    .format("%Y-%m-%dT%H:%M:%S%:z"),
                get(&self.down_mbps),
                get(&self.up_mbps),
                get(&self.latency_ms),
                get(&self.ping_drop),
                get(&self.power_w),
            ));
        }
        csv
    }
}

impl Data {
    /// Status that's recent enough to trust as "live".
    pub fn live(&self) -> Option<&Status> {
        self.status.as_ref().filter(|s| {
            s.at.is_some_and(|t| Utc::now() - t < chrono::Duration::seconds(30))
        })
    }
}

/// Polls the dish on a background thread. `fast` (popup open) polls status every second.
pub struct Monitor {
    data: Mutex<Data>,
    version: AtomicU64,
    pub fast: AtomicBool,
}

impl Monitor {
    pub fn start() -> Arc<Self> {
        let monitor = Arc::new(Self {
            data: Mutex::default(),
            version: AtomicU64::new(0),
            fast: AtomicBool::new(false),
        });
        let m = monitor.clone();
        std::thread::Builder::new()
            .name("dish".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => return log::error!("dish runtime: {e}"),
                };
                rt.block_on(m.run());
            })
            .ok();
        monitor
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    pub fn data(&self) -> Data {
        self.data.lock().map(|d| d.clone()).unwrap_or_default()
    }

    fn update(&self, f: impl FnOnce(&mut Data)) {
        if let Ok(mut d) = self.data.lock() {
            f(&mut d);
        }
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    async fn run(self: Arc<Self>) {
        let mut client = Client::new(ADDR);
        let mut tick: u64 = 0;
        let mut last_slot_map: Option<(DateTime<Utc>, ObstructionMap)> = None;
        loop {
            let fast = self.fast.load(Ordering::Relaxed);
            // Status: 1 s with the popup open, else 10 s. History: 5 s / 60 s. Map: 30 s / 10 min.
            let every =
                |fast_s: u64, slow_s: u64| tick.is_multiple_of(if fast { fast_s } else { slow_s });
            let mut ok = true;
            if every(1, 10) {
                match client.status().await {
                    Ok(s) => self.update(|d| {
                        d.status = Some(s);
                        d.error = None;
                    }),
                    Err(e) => {
                        ok = false;
                        let msg = format!("{e:#}");
                        if self
                            .data
                            .lock()
                            .map(|d| d.error.as_deref() != Some(&msg))
                            .unwrap_or(true)
                        {
                            log::info!("dish unreachable: {msg}");
                        }
                        self.update(|d| d.error = Some(msg));
                    }
                }
            }
            if ok && every(5, 60) {
                match client.history().await {
                    Ok(h) => self.update(|d| d.history = Some(h)),
                    Err(e) => log::warn!("dish history: {e:#}"),
                }
            }
            // While fast, fetch the map 1 s into every 15 s slot so consecutive maps bracket one
            // slot (the sky view uses the difference to identify the serving satellite).
            let now = Utc::now();
            let slot_start = fast && crate::pinger::slot_offset(now.timestamp()) == 1;
            if ok && (slot_start || every(30, 600)) {
                match client.obstruction_map().await {
                    Ok(m) => self.update(|d| {
                        if slot_start {
                            if let Some((t, prev)) = last_slot_map.take()
                                && (now - t).num_seconds() <= 16
                            {
                                d.slot_pair = Some((t, now, prev, m.clone()));
                            }
                            last_slot_map = Some((now, m.clone()));
                        }
                        d.map = Some(m);
                    }),
                    Err(e) => log::warn!("dish obstruction map: {e:#}"),
                }
            }
            // Not on a Starlink network (or dish down): back off.
            let wait = if ok { 1 } else { 15 };
            for _ in 0..wait {
                tokio::time::sleep(Duration::from_secs(1)).await;
                tick += 1;
                // Popup just opened: poll right away.
                if !fast && self.fast.load(Ordering::Relaxed) {
                    tick = 0;
                    break;
                }
            }
        }
    }
}

struct Client {
    grpc: tonic::client::Grpc<tonic::transport::Channel>,
}

impl Client {
    fn new(addr: &'static str) -> Self {
        let channel = tonic::transport::Endpoint::from_static(addr)
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(5))
            .connect_lazy();
        Self {
            grpc: tonic::client::Grpc::new(channel),
        }
    }

    async fn call(&mut self, kind: pb::request::Kind) -> Result<pb::response::Kind> {
        self.grpc.ready().await.context("connect")?;
        let path = tonic::codegen::http::uri::PathAndQuery::from_static(
            "/SpaceX.API.Device.Device/Handle",
        );
        let codec = tonic_prost::ProstCodec::<pb::Request, pb::Response>::default();
        let response = self
            .grpc
            .unary(
                tonic::Request::new(pb::Request { kind: Some(kind) }),
                path,
                codec,
            )
            .await
            .map_err(|s| anyhow::anyhow!("{}: {}", s.code(), s.message()))?;
        response.into_inner().kind.context("empty response")
    }

    async fn status(&mut self) -> Result<Status> {
        let pb::response::Kind::DishGetStatus(s) = self
            .call(pb::request::Kind::GetStatus(pb::Empty {}))
            .await?
        else {
            bail!("unexpected response");
        };
        Ok(status_from(s, Utc::now()))
    }

    async fn history(&mut self) -> Result<History> {
        let pb::response::Kind::DishGetHistory(h) = self
            .call(pb::request::Kind::GetHistory(pb::Empty {}))
            .await?
        else {
            bail!("unexpected response");
        };
        Ok(history_from(h))
    }

    async fn obstruction_map(&mut self) -> Result<ObstructionMap> {
        let pb::response::Kind::DishGetObstructionMap(m) = self
            .call(pb::request::Kind::DishGetObstructionMap(pb::Empty {}))
            .await?
        else {
            bail!("unexpected response");
        };
        if m.snr.len() != (m.num_rows * m.num_cols) as usize {
            bail!("obstruction map size mismatch");
        }
        Ok(ObstructionMap {
            rows: m.num_rows as usize,
            cols: m.num_cols as usize,
            snr: m.snr,
            max_theta_deg: if m.max_theta_deg > 0.0 {
                m.max_theta_deg
            } else {
                80.0
            },
        })
    }
}

/// Clears the dish's obstruction map (the same as "Reset obstruction map" in the Starlink app).
/// The dish rebuilds it over the next hours. Blocking; call from a worker thread.
pub fn clear_obstruction_map() -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let mut c = Client::new(ADDR);
        c.call(pb::request::Kind::DishClearObstructionMap(pb::Empty {}))
            .await
            .context("reset obstruction map")?;
        Ok(())
    })
}

/// Runs Starlink's own speed test on the router: it measures the Starlink link itself, not this
/// computer's Wi-Fi / Ethernet. Blocking; call from a worker thread.
pub fn router_speedtest(
    run: &crate::speedtest::Run,
    ping_ms: Option<f64>,
) -> Result<crate::speedtest::SpeedResult> {
    use crate::speedtest::{Phase, SpeedResult};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let mut c = Client::new(ROUTER_ADDR);
        c.call(pb::request::Kind::StartSpeedtest(pb::Empty {}))
            .await
            .context("start speed test")?;
        let start = std::time::Instant::now();
        // The router's test takes about 25 s; give up after 90 s.
        let mut test_id = None;
        let (down, up) = loop {
            if run.cancel.load(Ordering::Relaxed) {
                bail!("cancelled");
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            if start.elapsed() > Duration::from_secs(90) {
                bail!("router speed test timed out");
            }
            let pb::response::Kind::GetSpeedtestStatus(r) = c
                .call(pb::request::Kind::GetSpeedtestStatus(pb::Empty {}))
                .await?
            else {
                bail!("unexpected response");
            };
            let Some(st) = r.status else { continue };
            // Ignore the previous test's result until the new one shows up.
            if test_id.is_none() && st.running {
                test_id = Some(st.id);
            }
            if test_id != Some(st.id) {
                continue;
            }
            let down = st.down.unwrap_or_default();
            let up = st.up.unwrap_or_default();
            for d in [&down, &up] {
                if d.err > 1 {
                    bail!("router speed test failed (error {})", d.err);
                }
            }
            let uploading = !up.throughputs_mbps.is_empty();
            let current = if uploading { &up } else { &down }
                .throughputs_mbps
                .last()
                .copied()
                .unwrap_or(0.0) as f64;
            let elapsed = start.elapsed().as_secs_f32();
            run.set(|p| {
                p.ping_ms = ping_ms;
                p.phase = if uploading {
                    Phase::Upload
                } else {
                    Phase::Download
                };
                p.mbps = current;
                p.fraction = (elapsed / 26.0).min(0.97);
                if uploading {
                    p.down_mbps = Some(summarize(&down.throughputs_mbps));
                }
            });
            if !st.running {
                break (down.throughputs_mbps, up.throughputs_mbps);
            }
        };
        if down.is_empty() || up.is_empty() {
            bail!("router speed test returned no result");
        }
        Ok(SpeedResult {
            at: chrono::Local::now(),
            ping_ms: ping_ms.unwrap_or(0.0),
            jitter_ms: 0.0,
            down_mbps: summarize(&down),
            up_mbps: summarize(&up),
            bytes: None,
            server: Some("Starlink router".into()),
        })
    })
}

/// Mean throughput, skipping the ramp-up at the start.
fn summarize(samples: &[f32]) -> f64 {
    let skip = (samples.len() / 8).min(4);
    let v = &samples[skip..];
    if v.is_empty() {
        0.0
    } else {
        v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64
    }
}

fn status_from(s: pb::DishGetStatusResponse, now: DateTime<Utc>) -> Status {
    let info = s.device_info.unwrap_or_default();
    let obstruction = s.obstruction_stats.unwrap_or_default();
    let outage = s.outage.map(|o| outage_cause(o.cause));
    Status {
        at: Some(now),
        hardware: info.hardware_version,
        software: info.software_version,
        uptime_s: s.device_state.map(|d| d.uptime_s).unwrap_or(0),
        down_mbps: s.downlink_throughput_bps as f64 / 1e6,
        up_mbps: s.uplink_throughput_bps as f64 / 1e6,
        latency_ms: (outage.is_none() && s.pop_ping_latency_ms > 0.0)
            .then_some(s.pop_ping_latency_ms as f64),
        ping_drop: s.pop_ping_drop_rate as f64,
        fraction_obstructed: obstruction.fraction_obstructed as f64,
        currently_obstructed: obstruction.currently_obstructed,
        boresight_az: s.boresight_azimuth_deg as f64,
        boresight_el: s.boresight_elevation_deg as f64,
        alerts: s.alerts.map(alert_names).unwrap_or_default(),
        outage,
        eth_speed_mbps: s.eth_speed_mbps,
        gps_sats: s.gps_stats.as_ref().map(|g| g.gps_sats).unwrap_or(0),
        gps_valid: s.gps_stats.as_ref().is_some_and(|g| g.gps_valid),
        snr_ok: s.is_snr_above_noise_floor,
    }
}

/// Unrolls the ring buffers so the oldest sample comes first.
fn history_from(h: pb::DishGetHistoryResponse) -> History {
    let current = h.current;
    let unroll = |v: Vec<f32>, scale: f32| -> Vec<f32> {
        let n = v.len();
        if n == 0 {
            return v;
        }
        // Fewer samples than the buffer holds: the dish booted recently and data starts at 0.
        if (current as usize) < n {
            return v[..current as usize].iter().map(|x| x * scale).collect();
        }
        let start = (current as usize) % n;
        (0..n).map(|i| v[(start + i) % n] * scale).collect()
    };
    let mut outages: Vec<Outage> = h
        .outages
        .iter()
        .map(|o| Outage {
            cause: outage_cause(o.cause),
            start: gps_to_utc(o.start_timestamp_ns),
            duration_s: o.duration_ns as f64 / 1e9,
        })
        .collect();
    outages.sort_by_key(|o| o.start);
    History {
        latency_ms: unroll(h.pop_ping_latency_ms, 1.0),
        ping_drop: unroll(h.pop_ping_drop_rate, 1.0),
        down_mbps: unroll(h.downlink_throughput_bps, 1e-6),
        up_mbps: unroll(h.uplink_throughput_bps, 1e-6),
        power_w: unroll(h.power_in, 1.0),
        outages,
    }
}

/// GPS epoch (1980-01-06) in Unix seconds, and the current GPS-UTC leap second offset.
const GPS_EPOCH_UNIX_S: i64 = 315_964_800;
const GPS_LEAP_S: i64 = 18;

fn gps_to_utc(gps_ns: i64) -> DateTime<Utc> {
    let ns = gps_ns + (GPS_EPOCH_UNIX_S - GPS_LEAP_S) * 1_000_000_000;
    Utc.timestamp_nanos(ns)
}

fn outage_cause(cause: i32) -> String {
    match cause {
        1 => "Booting",
        2 => "Stowed",
        3 => "Thermal shutdown",
        4 => "No schedule",
        5 => "No satellites",
        6 => "Obstructed",
        7 => "No downlink",
        8 => "No pings",
        9 => "Actuator activity",
        10 => "Cable test",
        11 => "Sleeping",
        13 => "Searching for satellites",
        14 => "RF inhibited",
        _ => "Unknown",
    }
    .to_string()
}

fn alert_names(a: pb::Alerts) -> Vec<String> {
    [
        (a.motors_stuck, "Motors stuck"),
        (a.thermal_shutdown, "Thermal shutdown"),
        (a.thermal_throttle, "Thermal throttling"),
        (a.unexpected_location, "Unexpected location"),
        (a.mast_not_near_vertical, "Mast not vertical"),
        (a.slow_ethernet_speeds, "Slow Ethernet link"),
        (a.slow_ethernet_speeds_100, "Ethernet below 100 Mbps"),
        (a.power_supply_thermal_throttle, "Power supply throttling"),
        (a.lower_signal_than_predicted, "Lower signal than predicted"),
        (a.dish_water_detected, "Water detected in dish"),
        (a.router_water_detected, "Water detected in router"),
        (a.no_ethernet_link, "No Ethernet link"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, name)| name.to_string())
    .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn history_csv() {
        let h = History {
            latency_ms: vec![30.0, 41.5],
            ping_drop: vec![0.0, 1.0],
            down_mbps: vec![12.345, 200.0],
            up_mbps: vec![1.0, 2.0],
            power_w: vec![40.0],
            outages: vec![],
        };
        let csv = h.to_csv(Utc::now());
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines[0],
            "time,download_mbps,upload_mbps,latency_ms,ping_drop,power_w"
        );
        assert!(
            lines[1].ends_with(",12.35,1.00,30.0,0.000,40.0"),
            "{}",
            lines[1]
        );
        // A missing power sample reads as 0.
        assert!(
            lines[2].ends_with(",200.00,2.00,41.5,1.000,0.0"),
            "{}",
            lines[2]
        );
    }

    use super::*;

    #[test]
    fn unrolls_ring_buffer() {
        let h = pb::DishGetHistoryResponse {
            current: 7, // next write at index 7 % 5 = 2
            pop_ping_latency_ms: vec![30.0, 31.0, 27.0, 28.0, 29.0],
            ..Default::default()
        };
        assert_eq!(
            history_from(h).latency_ms,
            vec![27.0, 28.0, 29.0, 30.0, 31.0]
        );

        let fresh = pb::DishGetHistoryResponse {
            current: 2,
            pop_ping_latency_ms: vec![10.0, 11.0, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        assert_eq!(history_from(fresh).latency_ms, vec![10.0, 11.0]);
    }

    #[test]
    fn gps_time() {
        // 2026-11-30T05:04:36Z expressed as GPS nanoseconds.
        let utc = Utc.with_ymd_and_hms(2026, 11, 30, 5, 4, 36).unwrap();
        let gps_ns = (utc.timestamp() - GPS_EPOCH_UNIX_S + GPS_LEAP_S) * 1_000_000_000;
        assert_eq!(gps_to_utc(gps_ns), utc);
    }

    #[test]
    fn round_trips_request() {
        use prost::Message as _;
        let bytes = pb::Request {
            kind: Some(pb::request::Kind::GetStatus(pb::Empty {})),
        }
        .encode_to_vec();
        // field 1004, wire type 2 (length-delimited), empty body
        assert_eq!(bytes, vec![0xe2, 0x3e, 0x00]);
    }

    /// Talks to a real dish: `cargo test -- --ignored dish_live --nocapture`
    #[test]
    #[ignore]
    fn dish_live() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let mut c = Client::new(ADDR);
            let s = c.status().await.unwrap();
            println!("{s:#?}");
            let h = c.history().await.unwrap();
            println!(
                "history: {} samples, last latency {:?}, outages {:?}",
                h.latency_ms.len(),
                h.latency_ms.last(),
                h.outages.last()
            );
            let m = c.obstruction_map().await.unwrap();
            println!("map {}x{} max_theta {}", m.rows, m.cols, m.max_theta_deg);
        });
    }
}

#[cfg(test)]
mod router_tests {
    /// Runs Starlink's speed test on a real router: `cargo test -- --ignored router_live --nocapture`
    #[test]
    #[ignore]
    fn router_live() {
        let run = crate::speedtest::Run::default();
        let r = super::router_speedtest(&run, Some(40.0)).unwrap();
        println!("{r:#?}");
        assert!(r.down_mbps > 0.0 && r.up_mbps > 0.0);
    }
}
