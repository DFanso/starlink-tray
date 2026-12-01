//! Starlink account API calls, made through the browser [`Session`].

use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use gpui_kit::{AsyncApp, Entity};
use serde_json::Value;

use crate::{
    session::{Session, is_signed_in},
    status::{ServiceInfo, Telemetry, parse_outage},
    usage::Usage,
};

const TIMEOUT: Duration = Duration::from_secs(20);

/// Everything besides usage. Each part is optional: a failure there should not hide usage.
#[derive(Clone, Debug, Default)]
pub struct Extras {
    pub telemetry: Option<Telemetry>,
    pub service: Option<ServiceInfo>,
    pub outage: bool,
}

pub enum Outcome {
    Data(Usage, Extras),
    SignInRequired,
}

/// Account/service-line ids discovered on the first successful call.
#[derive(Clone, Default, Debug)]
pub struct Ids {
    pub account_id: Option<String>,
    pub service_line: Option<String>,
}

fn network_error(status: u16, body: &str) -> Result<()> {
    if status == 0 {
        bail!(
            "network error: {}",
            body.chars().take(120).collect::<String>()
        );
    }
    Ok(())
}

pub async fn get_usage(
    session: &Entity<Session>,
    service_line_override: Option<String>,
    ids: &mut Ids,
    cx: &mut AsyncApp,
) -> Result<Outcome> {
    let mut user = Session::fetch(session, "/api/auth/auth/user", TIMEOUT, cx).await?;
    network_error(user.status, &user.body)?;
    if !is_signed_in(&user) {
        if !Session::try_silent_renew(session, cx).await? {
            return Ok(Outcome::SignInRequired);
        }
        user = Session::fetch(session, "/api/auth/auth/user", TIMEOUT, cx).await?;
        if !is_signed_in(&user) {
            return Ok(Outcome::SignInRequired);
        }
    }

    let profile: Value = serde_json::from_str(&user.body)?;
    let account_id = profile["accountId"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| ids.account_id.clone())
        .context("no account id in the Starlink profile")?;
    if ids.account_id.as_deref() != Some(account_id.as_str()) {
        ids.service_line = None; // different account – rediscover
        ids.account_id = Some(account_id.clone());
    }

    let service_line = match service_line_override.filter(|s| !s.trim().is_empty()) {
        Some(sl) => sl.trim().to_string(),
        None => match ids.service_line.clone() {
            Some(sl) => sl,
            None => {
                let r = Session::fetch(
                    session,
                    "/api/accounts/v1/accounts/service-line-numbers?Page=0&Limit=10",
                    TIMEOUT,
                    cx,
                )
                .await?;
                network_error(r.status, &r.body)?;
                if !r.is_json_ok() {
                    bail!("service line lookup failed (HTTP {})", r.status);
                }
                let v: Value = serde_json::from_str(&r.body)?;
                let sl = v["content"]["results"]
                    .as_array()
                    .and_then(|a| a.iter().find_map(Value::as_str))
                    .context("no service lines on this account")?
                    .to_string();
                ids.service_line = Some(sl.clone());
                sl
            }
        },
    };

    let path = format!(
        "/api/telemetryagg/v1/data-usage/account/{account_id}/service-line/{service_line}/annotated"
    );
    let mut r = Session::fetch(session, &path, TIMEOUT, cx).await?;
    network_error(r.status, &r.body)?;
    if matches!(r.status, 401 | 403) {
        // The API token can expire while the login itself is still good: let the account page
        // renew it and try once more before asking the user to sign in.
        if !Session::try_silent_renew(session, cx).await? {
            return Ok(Outcome::SignInRequired);
        }
        r = Session::fetch(session, &path, TIMEOUT, cx).await?;
        network_error(r.status, &r.body)?;
        if matches!(r.status, 401 | 403) {
            return Ok(Outcome::SignInRequired);
        }
    }
    if !r.is_json_ok() {
        bail!("usage request failed (HTTP {})", r.status);
    }
    let usage = Usage::parse(&r.body, &service_line)?;

    let mut extras = Extras::default();
    match Session::fetch(
        session,
        &format!("/api/webagg/v2/accounts/service-line/{service_line}"),
        TIMEOUT,
        cx,
    )
    .await
    {
        Ok(r) if r.is_json_ok() => extras.service = ServiceInfo::parse(&r.body).ok(),
        Ok(r) => log::warn!("service line: HTTP {}", r.status),
        Err(e) => log::warn!("service line: {e:#}"),
    }
    if let Some(service) = &extras.service {
        extras.telemetry = get_telemetry(session, service, cx).await;
    }
    if let Ok(r) = Session::fetch(session, "/api/webagg/v1/public/outages", TIMEOUT, cx).await
        && r.is_json_ok()
    {
        extras.outage = parse_outage(&r.body);
    }

    Ok(Outcome::Data(usage, extras))
}

/// Latest dish / router telemetry. Starlink takes a sample every 15 s and it reaches this API
/// roughly 30 s later, so polling more often than every 15 s gains nothing.
pub async fn get_telemetry(
    session: &Entity<Session>,
    service: &ServiceInfo,
    cx: &mut AsyncApp,
) -> Option<Telemetry> {
    if service.device_ids.is_empty() {
        return None;
    }
    let body = service.telemetry_request();
    match Session::post_json(
        session,
        "/api/device-data/cache/v1/telemetry/external",
        &body,
        TIMEOUT,
        cx,
    )
    .await
    {
        Ok(r) if r.is_json_ok() => match Telemetry::parse(&r.body) {
            Ok(t) => Some(t),
            Err(e) => {
                log::warn!("telemetry: {e:#}");
                None
            }
        },
        Ok(r) => {
            log::warn!("telemetry: HTTP {}", r.status);
            None
        }
        Err(e) => {
            log::warn!("telemetry: {e:#}");
            None
        }
    }
}
