//! Microsoft account OAuth: device-code sign-in and refresh tokens.
//!
//! Two flavours exist:
//! * [`MsaFlow::Live`]: the `login.live.com` endpoints with the
//!   `service::user.auth.xboxlive.com::MBI_SSL` scope. This is what the
//!   Minecraft launcher's client id works with and is the default.
//! * [`MsaFlow::Azure`]: Microsoft identity platform (`login.microsoftonline.com`)
//!   with `XboxLive.signin offline_access`, for your own Azure app id. Mojang
//!   must have approved that app for the Minecraft services API.

use crate::http::{self, Body};
use crate::{time, Endpoints, Error};
use serde_json::Value;
use std::time::Duration;

/// The client id the Minecraft launcher uses with `login.live.com`.
pub const LAUNCHER_CLIENT_ID: &str = "00000000402b5328";
const LIVE_SCOPE: &str = "service::user.auth.xboxlive.com::MBI_SSL";
const AZURE_SCOPE: &str = "XboxLive.signin offline_access";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MsaFlow {
    Live,
    Azure,
}

impl MsaFlow {
    pub fn name(self) -> &'static str {
        match self {
            MsaFlow::Live => "live",
            MsaFlow::Azure => "azure",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "live" => Some(MsaFlow::Live),
            "azure" => Some(MsaFlow::Azure),
            _ => None,
        }
    }

    /// Prefix of the Xbox `RpsTicket` for tokens of this flow.
    pub(crate) fn rps_prefix(self) -> &'static str {
        match self {
            MsaFlow::Live => "t=",
            MsaFlow::Azure => "d=",
        }
    }

    fn scope(self) -> &'static str {
        match self {
            MsaFlow::Live => LIVE_SCOPE,
            MsaFlow::Azure => AZURE_SCOPE,
        }
    }

    fn device_code_url(self, e: &Endpoints) -> &str {
        match self {
            MsaFlow::Live => &e.live_device_code,
            MsaFlow::Azure => &e.azure_device_code,
        }
    }

    fn token_url(self, e: &Endpoints) -> &str {
        match self {
            MsaFlow::Live => &e.live_token,
            MsaFlow::Azure => &e.azure_token,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MsaConfig {
    pub flow: MsaFlow,
    pub client_id: String,
}

impl Default for MsaConfig {
    fn default() -> Self {
        Self {
            flow: MsaFlow::Live,
            client_id: LAUNCHER_CLIENT_ID.into(),
        }
    }
}

/// What to show the user: "go to `verification_uri` and enter `user_code`".
#[derive(Debug, Clone)]
pub struct DeviceCode {
    pub user_code: String,
    pub device_code: String,
    pub verification_uri: String,
    /// Polling interval requested by the server.
    pub interval: Duration,
    pub expires_in: Duration,
    /// Ready-made instruction text, when the server provides one.
    pub message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MsaToken {
    pub access_token: String,
    pub refresh_token: String,
    /// Unix seconds.
    pub expires_at: u64,
}

pub async fn request_device_code(e: &Endpoints, cfg: &MsaConfig) -> Result<DeviceCode, Error> {
    let mut form = vec![
        ("client_id", cfg.client_id.as_str()),
        ("scope", cfg.flow.scope()),
    ];
    if cfg.flow == MsaFlow::Live {
        form.push(("response_type", "device_code"));
    }
    let r = http::request("POST", cfg.flow.device_code_url(e), &[], Body::Form(&form)).await?;
    let j = r.json()?;
    if !r.is_success() {
        return Err(oauth_error(&j, r.status));
    }
    let s = |k: &str| j[k].as_str().map(str::to_owned);
    Ok(DeviceCode {
        user_code: s("user_code").ok_or_else(|| missing("user_code"))?,
        device_code: s("device_code").ok_or_else(|| missing("device_code"))?,
        verification_uri: s("verification_uri").ok_or_else(|| missing("verification_uri"))?,
        interval: Duration::from_secs(j["interval"].as_u64().unwrap_or(5).max(1)),
        expires_in: Duration::from_secs(j["expires_in"].as_u64().unwrap_or(900)),
        message: s("message"),
    })
}

/// Poll the token endpoint until the user finished signing in.
pub async fn poll_device_code(
    e: &Endpoints,
    cfg: &MsaConfig,
    code: &DeviceCode,
) -> Result<MsaToken, Error> {
    let deadline = tokio::time::Instant::now() + code.expires_in;
    let mut interval = code.interval;
    let form = [
        ("client_id", cfg.client_id.as_str()),
        ("device_code", code.device_code.as_str()),
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
    ];
    loop {
        tokio::time::sleep(interval).await;
        if tokio::time::Instant::now() > deadline {
            return Err(Error::LoginAborted("device code expired".into()));
        }
        let r = http::request("POST", cfg.flow.token_url(e), &[], Body::Form(&form)).await?;
        let j = r.json()?;
        if r.is_success() {
            return token_from(&j);
        }
        match j["error"].as_str().unwrap_or("") {
            "authorization_pending" => {}
            "slow_down" => interval += Duration::from_secs(5),
            "expired_token" | "code_expired" => {
                return Err(Error::LoginAborted("device code expired".into()))
            }
            "authorization_declined" | "access_denied" => {
                return Err(Error::LoginAborted("sign-in was declined".into()))
            }
            _ => return Err(oauth_error(&j, r.status)),
        }
    }
}

pub async fn refresh(
    e: &Endpoints,
    cfg: &MsaConfig,
    refresh_token: &str,
) -> Result<MsaToken, Error> {
    let form = [
        ("client_id", cfg.client_id.as_str()),
        ("refresh_token", refresh_token),
        ("grant_type", "refresh_token"),
        ("scope", cfg.flow.scope()),
    ];
    let r = http::request("POST", cfg.flow.token_url(e), &[], Body::Form(&form)).await?;
    let j = r.json()?;
    if !r.is_success() {
        return Err(oauth_error(&j, r.status));
    }
    token_from(&j)
}

fn token_from(j: &Value) -> Result<MsaToken, Error> {
    Ok(MsaToken {
        access_token: j["access_token"]
            .as_str()
            .ok_or_else(|| missing("access_token"))?
            .to_owned(),
        refresh_token: j["refresh_token"]
            .as_str()
            .ok_or_else(|| missing("refresh_token"))?
            .to_owned(),
        expires_at: time::now_secs() + j["expires_in"].as_u64().unwrap_or(3600),
    })
}

fn oauth_error(j: &Value, status: u16) -> Error {
    let code = j["error"].as_str().unwrap_or("unknown_error");
    match j["error_description"].as_str() {
        Some(d) => Error::Msa(format!("{code}: {d}")),
        None => Error::Msa(format!("{code} (HTTP {status})")),
    }
}

fn missing(field: &str) -> Error {
    Error::Msa(format!("response without {field}"))
}
