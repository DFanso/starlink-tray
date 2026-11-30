//! Dish / router telemetry and service-line info.
//!
//! * `/api/device-data/cache/v1/telemetry/external` – column-oriented rows per device type
//!   (`u` = dish / user terminal, `r` = router), with column names and alert names in the response.
//! * `/api/webagg/v2/accounts/service-line/{sl}` – nickname, plan and subscription state.
//! * `/api/webagg/v1/public/outages` – `content` is null when there is no reported outage.

use anyhow::{Context as _, Result};
use chrono::{DateTime, TimeZone as _, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Telemetry older than this means the dish is not reporting (offline / powered down).
pub const STALE_AFTER_MINUTES: i64 = 15;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Dish {
    pub id: String,
    pub reported_at: Option<DateTime<Utc>>,
    pub downlink_mbps: Option<f64>,
    pub uplink_mbps: Option<f64>,
    /// 0..1
    pub ping_drop: Option<f64>,
    pub latency_ms: Option<f64>,
    /// Percent of time obstructed (already a percentage, e.g. 0.0026 = 0.0026 %).
    pub obstruction_pct: Option<f64>,
    pub uptime_s: Option<u64>,
    pub software: Option<String>,
    pub alerts: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Router {
    pub id: String,
    pub reported_at: Option<DateTime<Utc>>,
    pub clients: Option<u32>,
    pub internet_latency_ms: Option<f64>,
    pub internet_ping_drop: Option<f64>,
    pub uptime_s: Option<u64>,
    pub software: Option<String>,
    pub alerts: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Telemetry {
    pub dish: Option<Dish>,
    pub router: Option<Router>,
}

impl Dish {
    pub fn online_at(&self, now: DateTime<Utc>) -> bool {
        self.reported_at
            .is_some_and(|t| now - t < chrono::Duration::minutes(STALE_AFTER_MINUTES))
    }

    pub fn online(&self) -> bool {
        self.online_at(Utc::now())
    }
}

/// Row accessor by column name.
struct Row<'a> {
    cols: &'a [String],
    vals: &'a [Value],
}

impl Row<'_> {
    fn get(&self, name: &str) -> Option<&Value> {
        let i = self.cols.iter().position(|c| c == name)?;
        self.vals.get(i).filter(|v| !v.is_null())
    }
    fn f64(&self, name: &str) -> Option<f64> {
        self.get(name)?.as_f64()
    }
    fn u64(&self, name: &str) -> Option<u64> {
        let v = self.get(name)?;
        v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64))
    }
    fn str(&self, name: &str) -> Option<String> {
        self.get(name)?
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }
    fn time(&self) -> Option<DateTime<Utc>> {
        let ns = self.get("UtcTimestampNs")?.as_i64()?;
        Utc.timestamp_opt(ns / 1_000_000_000, (ns % 1_000_000_000) as u32)
            .single()
    }
    fn alerts(&self, names: &Value) -> Vec<String> {
        self.get("ActiveAlerts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|a| {
                let key = match a {
                    Value::Number(n) => n.to_string(),
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                names[&key]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("alert {key}"))
            })
            .collect()
    }
}

impl Telemetry {
    pub fn parse(json: &str) -> Result<Self> {
        let root: Value = serde_json::from_str(json).context("telemetry is not JSON")?;
        let data = &root["data"];
        let alert_names = &root["metadata"]["enums"]["AlertsByDeviceType"];
        let columns: std::collections::HashMap<String, Vec<String>> =
            serde_json::from_value(data["columnNamesByDeviceType"].clone()).unwrap_or_default();

        let mut out = Telemetry::default();
        for vals in data["values"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_array)
        {
            let Some(kind) = vals.first().and_then(Value::as_str) else {
                continue;
            };
            let Some(cols) = columns.get(kind) else {
                continue;
            };
            let row = Row { cols, vals };
            match kind {
                "u" => {
                    let dish = Dish {
                        id: row.str("DeviceId").unwrap_or_default(),
                        reported_at: row.time(),
                        downlink_mbps: row.f64("DownlinkThroughput"),
                        uplink_mbps: row.f64("UplinkThroughput"),
                        ping_drop: row.f64("PingDropRateAvg"),
                        latency_ms: row.f64("PingLatencyMsAvg"),
                        obstruction_pct: row.f64("ObstructionPercentTime"),
                        uptime_s: row.u64("Uptime"),
                        software: row.str("RunningSoftwareVersion"),
                        alerts: row.alerts(&alert_names["u"]),
                    };
                    // Keep the most recent report if there are several.
                    if out
                        .dish
                        .as_ref()
                        .is_none_or(|d| d.reported_at < dish.reported_at)
                    {
                        out.dish = Some(dish);
                    }
                }
                "r" => {
                    let router = Router {
                        id: row.str("DeviceId").unwrap_or_default(),
                        reported_at: row.time(),
                        clients: row.u64("Clients").map(|c| c as u32),
                        internet_latency_ms: row.f64("InternetPingLatencyMs"),
                        internet_ping_drop: row.f64("InternetPingDropRate"),
                        uptime_s: row.u64("WifiUptimeS"),
                        software: row.str("WifiSoftwareVersion"),
                        alerts: row.alerts(&alert_names["r"]),
                    };
                    if out
                        .router
                        .as_ref()
                        .is_none_or(|r| r.reported_at < router.reported_at)
                    {
                        out.router = Some(router);
                    }
                }
                _ => {}
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ServiceInfo {
    pub nickname: Option<String>,
    /// Telemetry device ids: `ut<terminal>`, `ip-ut<terminal>`, `Router-<router>`.
    #[serde(default)]
    pub device_ids: Vec<String>,
    pub plan: Option<String>,
    pub active: bool,
    pub paused: bool,
    pub suspended: bool,
    /// Dish (or service address) latitude / longitude, for the sky view. Stays on this computer.
    #[serde(default)]
    pub location: Option<(f64, f64)>,
}

impl ServiceInfo {
    pub fn parse(json: &str) -> Result<Self> {
        let root: Value = serde_json::from_str(json).context("service line is not JSON")?;
        let c = &root["content"];
        let sub = &c["subscription"];
        let s = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let mut device_ids = Vec::new();
        for ut in c["userTerminals"].as_array().into_iter().flatten() {
            if let Some(id) = s(&ut["userTerminalId"]) {
                device_ids.push(format!("ut{id}"));
                device_ids.push(format!("ip-ut{id}"));
            }
            for r in ut["routers"].as_array().into_iter().flatten() {
                if let Some(id) = s(&r["routerId"]) {
                    device_ids.push(format!("Router-{id}"));
                }
            }
        }
        for r in c["routers"].as_array().into_iter().flatten() {
            if let Some(id) = s(&r["routerId"]) {
                device_ids.push(format!("Router-{id}"));
            }
        }
        device_ids.dedup();
        let terminal = c["userTerminals"].as_array().and_then(|a| a.first());
        let coords = |lat: &Value, lon: &Value| {
            Some((lat.as_f64()?, lon.as_f64()?)).filter(|(a, b)| *a != 0.0 || *b != 0.0)
        };
        let location = terminal
            .and_then(|t| coords(&t["latitude"], &t["longitude"]))
            .or_else(|| {
                coords(
                    &c["serviceAddress"]["geoLocation"]["latitude"],
                    &c["serviceAddress"]["geoLocation"]["longitude"],
                )
            });
        Ok(Self {
            nickname: s(&c["nickname"]).or_else(|| s(&c["displayName"])),
            device_ids,
            plan: s(&sub["productDescription"]),
            active: sub["active"].as_bool().unwrap_or(true),
            paused: sub["isPaused"].as_bool().unwrap_or(false),
            suspended: sub["isSuspended"].as_bool().unwrap_or(false),
            location,
        })
    }

    /// Request body for `/api/device-data/cache/v1/telemetry/external`.
    pub fn telemetry_request(&self) -> String {
        serde_json::json!({
            "filters": [{ "operator": "in", "field": "DeviceId", "value": self.device_ids }]
        })
        .to_string()
    }

    pub fn state_label(&self) -> &'static str {
        if self.suspended {
            "Suspended"
        } else if self.paused {
            "Paused"
        } else if self.active {
            "Active"
        } else {
            "Inactive"
        }
    }
}

/// True when Starlink reports an outage affecting this account.
pub fn parse_outage(json: &str) -> bool {
    serde_json::from_str::<Value>(json)
        .map(|v| match &v["content"] {
            Value::Null => false,
            Value::Array(a) => !a.is_empty(),
            Value::Object(o) => !o.is_empty(),
            _ => false,
        })
        .unwrap_or(false)
}

/// "2d 17h", "5h 3m", "42m".
pub fn fmt_duration(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3_600, secs % 3_600 / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

/// "snake_case_alert" → "Snake case alert".
pub fn humanize(alert: &str) -> String {
    let s = alert.replace('_', " ");
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TELEMETRY: &str = r#"{"data":{"values":[
      ["u",1796019222000000000,"ut-1",0.3647,2.3434,0,38,0.0026,236862,1,600687120926900223,-1,"2026.11.12.mr91205","LK",false,[61]],
      ["r",1796019209000000000,"Router-1",236878,"2026.11.10.mr90481.3","",false,0,false,0,50.245,0,38.49,0,0.45,4,0,2,2,3842131929,1685195036,null,null,null,null,null,null,960,1201,1080.5,600,1201,900.5,null,null,null,-48,-39,-43.5,"ut-1",136,[]]],
      "columnNamesByDeviceType":{
        "u":["DeviceType","UtcTimestampNs","DeviceId","DownlinkThroughput","UplinkThroughput","PingDropRateAvg","PingLatencyMsAvg","ObstructionPercentTime","Uptime","SignalQuality","H3CellId","SecondsUntilSwupdateRebootPossible","RunningSoftwareVersion","CountryCode","InTerritorialWaters","ActiveAlerts"],
        "r":["DeviceType","UtcTimestampNs","DeviceId","WifiUptimeS","WifiSoftwareVersion","WifiHardwareVersion","WifiIsRepeater","WifiHopsFromController","WifiIsBypassed","InternetPingDropRate","InternetPingLatencyMs","WifiPopPingDropRate","WifiPopPingLatencyMs","DishPingDropRate","DishPingLatencyMs","Clients","Clients2Ghz","Clients5Ghz","ClientsEth","WanRxBytes","WanTxBytes","a","b","c","d","e","f","g","h","i","j","k","l","m","n","o","p","q","r2","DishId","ApiVersion","ActiveAlerts"]}},
      "metadata":{"enums":{"AlertsByDeviceType":{"u":{"61":"power_disconnect_detected"}}}}}"#;

    #[test]
    fn parses_telemetry() {
        let t = Telemetry::parse(TELEMETRY).unwrap();
        let d = t.dish.unwrap();
        assert_eq!(d.id, "ut-1");
        assert_eq!(d.latency_ms, Some(38.0));
        assert_eq!(d.uptime_s, Some(236_862));
        assert_eq!(d.software.as_deref(), Some("2026.11.12.mr91205"));
        assert_eq!(d.alerts, vec!["power_disconnect_detected"]);
        assert_eq!(d.reported_at.unwrap().timestamp(), 1_796_019_222);
        assert!(d.online_at(d.reported_at.unwrap() + chrono::Duration::minutes(5)));
        assert!(!d.online_at(d.reported_at.unwrap() + chrono::Duration::minutes(30)));
        let r = t.router.unwrap();
        assert_eq!(r.clients, Some(4));
        assert_eq!(r.internet_latency_ms, Some(50.245));
    }

    #[test]
    fn parses_service_and_outage() {
        let s = ServiceInfo::parse(r#"{"content":{"nickname":"Home","userTerminals":[{"userTerminalId":"513-1c","routers":[{"routerId":"0100FF1F"}]}],"routers":[],"subscription":{"productDescription":"Residential","active":true,"isPaused":false,"isSuspended":false}}}"#).unwrap();
        assert_eq!(
            s.device_ids,
            vec!["ut513-1c", "ip-ut513-1c", "Router-0100FF1F"]
        );
        assert!(s.telemetry_request().contains(r#""field":"DeviceId""#));
        assert_eq!(s.nickname.as_deref(), Some("Home"));
        assert_eq!(s.plan.as_deref(), Some("Residential"));
        assert_eq!(s.state_label(), "Active");
        assert!(!parse_outage(r#"{"content":null,"errors":[]}"#));
        assert!(parse_outage(r#"{"content":[{"cause":"x"}]}"#));
    }

    #[test]
    fn formats() {
        assert_eq!(fmt_duration(236_862), "2d 17h");
        assert_eq!(fmt_duration(3_700), "1h 1m");
        assert_eq!(fmt_duration(120), "2m");
        assert_eq!(
            humanize("power_disconnect_detected"),
            "Power disconnect detected"
        );
    }
}
