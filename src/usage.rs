//! Billing-cycle usage, parsed from Starlink's
//! `/api/telemetryagg/v1/data-usage/account/{acc}/service-line/{sl}/annotated` endpoint.

use anyhow::{Context as _, Result, bail};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Plans report a huge placeholder limit (100000 GB) when the data is unlimited.
const UNLIMITED_THRESHOLD_GB: f64 = 10_000.0;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Usage {
    pub service_line: String,
    pub cycle_start: DateTime<Utc>,
    pub cycle_end: DateTime<Utc>,
    pub total_gb: f64,
    /// `None` for unlimited plans.
    pub limit_gb: Option<f64>,
    /// GB per day of the cycle (all data buckets summed), starting at `cycle_start`.
    pub daily: Vec<f64>,
    pub fetched_at: DateTime<Local>,
}

impl Usage {
    pub fn parse(json: &str, service_line: &str) -> Result<Self> {
        Self::parse_at(json, service_line, Utc::now())
    }

    pub fn parse_at(json: &str, service_line: &str, now: DateTime<Utc>) -> Result<Self> {
        let root: Value = serde_json::from_str(json).context("usage response is not JSON")?;
        let content = &root["content"];
        let cycles = content["billingCyclesAnnotated"]
            .as_array()
            .context("usage response has no billingCyclesAnnotated")?;
        if cycles.is_empty() {
            bail!("Starlink returned no billing cycles");
        }

        let date = |c: &Value, key: &str| -> Result<DateTime<Utc>> {
            let s = c[key]
                .as_str()
                .with_context(|| format!("billing cycle has no {key}"))?;
            Ok(DateTime::parse_from_rfc3339(s)
                .with_context(|| format!("bad {key}: {s}"))?
                .with_timezone(&Utc))
        };

        let current = cycles
            .iter()
            .find(|c| matches!((date(c, "startDate"), date(c, "endDate")), (Ok(s), Ok(e)) if s <= now && now < e))
            .unwrap_or_else(|| cycles.last().unwrap());

        let daily: Vec<f64> = current["dailyData"]
            .as_array()
            .map(|days| {
                days.iter()
                    .map(|d| match d {
                        Value::Array(buckets) => buckets.iter().filter_map(Value::as_f64).sum(),
                        other => other.as_f64().unwrap_or(0.0),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let total_gb = current["totalAmountGB"]
            .as_f64()
            .unwrap_or_else(|| daily.iter().sum());

        let line_limit = current["dataUsageSummaryLines"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l["usageLimitGB"].as_f64())
            .fold(0.0_f64, f64::max);
        let limit = if line_limit > 0.0 {
            line_limit
        } else {
            content["servicePlan"]["usageLimitGB"]
                .as_f64()
                .unwrap_or(0.0)
        };
        let limit_gb = (limit > 0.0 && limit < UNLIMITED_THRESHOLD_GB).then_some(limit);

        Ok(Self {
            service_line: service_line.to_string(),
            cycle_start: date(current, "startDate")?,
            cycle_end: date(current, "endDate")?,
            total_gb,
            limit_gb,
            daily,
            fetched_at: Local::now(),
        })
    }

    pub fn cycle_days(&self) -> usize {
        ((self.cycle_end - self.cycle_start).num_hours() as f64 / 24.0)
            .round()
            .max(1.0) as usize
    }

    /// Index of "today" (UTC – Starlink buckets usage by UTC day) within the cycle.
    pub fn day_index_at(&self, now: DateTime<Utc>) -> usize {
        let days = (now.date_naive() - self.cycle_start.date_naive())
            .num_days()
            .max(0) as usize;
        days.min(self.cycle_days() - 1)
    }

    pub fn day_index(&self) -> usize {
        self.day_index_at(Utc::now())
    }

    pub fn today_gb(&self) -> f64 {
        self.daily.get(self.day_index()).copied().unwrap_or(0.0)
    }

    pub fn days_left_at(&self, now: DateTime<Utc>) -> f64 {
        ((self.cycle_end - now).num_seconds() as f64 / 86_400.0).max(0.0)
    }

    pub fn days_left(&self) -> f64 {
        self.days_left_at(Utc::now())
    }

    /// Average over completed days; today is partial so it is left out when possible.
    pub fn avg_per_day_at(&self, now: DateTime<Utc>) -> f64 {
        let idx = self.day_index_at(now);
        let today = self.daily.get(idx).copied().unwrap_or(0.0);
        if idx > 0 {
            (self.total_gb - today) / idx as f64
        } else {
            self.total_gb
        }
    }

    pub fn projected_gb(&self) -> f64 {
        let now = Utc::now();
        self.total_gb + self.avg_per_day_at(now) * self.days_left_at(now)
    }

    /// 0..=1, how far through the billing cycle we are.
    pub fn cycle_fraction(&self) -> f64 {
        let total = (self.cycle_end - self.cycle_start).num_seconds() as f64;
        let done = (Utc::now() - self.cycle_start).num_seconds() as f64;
        (done / total).clamp(0.0, 1.0)
    }
}

/// "546.4 GB", "1.25 TB".
pub fn fmt_gb(gb: f64) -> String {
    if gb >= 1000.0 {
        format!("{:.2} TB", gb / 1000.0)
    } else if gb >= 100.0 {
        format!("{gb:.0} GB")
    } else if gb >= 10.0 {
        format!("{gb:.1} GB")
    } else {
        format!("{gb:.2} GB")
    }
}

/// Very short label for the tray icon: "546", "1.2T", "12T".
pub fn icon_label(gb: f64) -> String {
    if gb < 999.5 {
        format!("{}", gb.round() as u64)
    } else if gb < 9_950.0 {
        format!("{:.1}T", gb / 1000.0)
    } else {
        format!("{}T", (gb / 1000.0).round() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"content":{"dataBuckets":[{"name":"Residential Data"}],
      "billingCyclesAnnotated":[
        {"dataUsageSummaryLines":[],"startDate":"2026-10-20T00:00:00+00:00","endDate":"2026-11-20T00:00:00+00:00","totalAmountGB":0,"dailyData":[]},
        {"dataUsageSummaryLines":[{"usageLimitGB":0,"consumedAmountGB":546.38}],
         "startDate":"2026-11-20T00:00:00+00:00","endDate":"2026-12-20T00:00:00+00:00",
         "totalAmountGB":546.38212403,
         "dailyData":[[48.6],[43.6],[67.1],[48.4],[115.7],[16.1],[15.0],[27.7],[25.9],[134.0],[4.38],[0],[0],[0],[0],[0],[0],[0],[0],[0],[0],[0],[0],[0],[0],[0],[0],[0],[0],[0]]}],
      "servicePlan":{"usageLimitGB":100000}},
      "errors":[],"isValid":true}"#;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-30T12:00:00+00:00")
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn parses_current_cycle() {
        let u = Usage::parse_at(SAMPLE, "SL-TEST", now()).unwrap();
        assert_eq!(u.cycle_days(), 30);
        assert!((u.total_gb - 546.382).abs() < 0.01);
        assert_eq!(u.limit_gb, None, "100000 GB placeholder means unlimited");
        assert_eq!(u.daily.len(), 30);
        assert_eq!(u.day_index_at(now()), 10);
        assert!((u.daily[10] - 4.38).abs() < 1e-9);
        assert!((u.days_left_at(now()) - 19.5).abs() < 1e-9);
        // (546.38 - 4.38) / 10 completed days
        assert!((u.avg_per_day_at(now()) - 54.2).abs() < 0.01);
    }

    #[test]
    fn falls_back_to_last_cycle() {
        let later = DateTime::parse_from_rfc3339("2027-02-01T00:00:00+00:00")
            .unwrap()
            .with_timezone(&Utc);
        let u = Usage::parse_at(SAMPLE, "SL-TEST", later).unwrap();
        assert_eq!(u.cycle_start.to_rfc3339(), "2026-11-20T00:00:00+00:00");
        assert_eq!(u.day_index_at(later), 29, "clamped to the last day");
    }

    #[test]
    fn rejects_garbage() {
        assert!(Usage::parse("<html>", "x").is_err());
        assert!(Usage::parse(r#"{"content":{"billingCyclesAnnotated":[]}}"#, "x").is_err());
    }

    #[test]
    fn labels() {
        assert_eq!(icon_label(546.38), "546");
        assert_eq!(icon_label(999.4), "999");
        assert_eq!(icon_label(1234.0), "1.2T");
        assert_eq!(icon_label(12_345.0), "12T");
        assert_eq!(fmt_gb(546.38), "546 GB");
        assert_eq!(fmt_gb(54.2), "54.2 GB");
        assert_eq!(fmt_gb(4.38), "4.38 GB");
        assert_eq!(fmt_gb(1250.0), "1.25 TB");
    }
}
