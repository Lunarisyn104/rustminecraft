//! Minecraft services (`api.minecraftservices.com`) and the session server.

use crate::http::{self, Body};
use crate::keys::ProfileKeys;
use crate::xbox::XstsToken;
use crate::{parse_uuid, time, uuid_simple, Endpoints, Error};
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct McToken {
    pub access_token: String,
    /// Unix seconds.
    pub expires_at: u64,
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub uuid: u128,
    pub name: String,
}

pub async fn login_with_xbox(e: &Endpoints, xsts: &XstsToken) -> Result<McToken, Error> {
    let body = json!({
        "identityToken": format!("XBL3.0 x={};{}", xsts.user_hash, xsts.token),
    });
    let r = http::request("POST", &e.mc_login_with_xbox, &[], Body::Json(&body)).await?;
    if !r.is_success() {
        return Err(services_error("login_with_xbox", &r));
    }
    let j = r.json()?;
    Ok(McToken {
        access_token: j["access_token"]
            .as_str()
            .ok_or_else(|| Error::Services("login_with_xbox without access_token".into()))?
            .to_owned(),
        expires_at: time::now_secs() + j["expires_in"].as_u64().unwrap_or(86400),
    })
}

pub async fn profile(e: &Endpoints, access_token: &str) -> Result<Profile, Error> {
    let auth = format!("Bearer {access_token}");
    let r = http::request(
        "GET",
        &e.mc_profile,
        &[("Authorization", &auth)],
        Body::Empty,
    )
    .await?;
    if r.status == 404 {
        return Err(Error::NoMinecraft);
    }
    if !r.is_success() {
        return Err(services_error("profile", &r));
    }
    let j = r.json()?;
    Ok(Profile {
        uuid: j["id"]
            .as_str()
            .and_then(parse_uuid)
            .ok_or_else(|| Error::Services("profile without id".into()))?,
        name: j["name"]
            .as_str()
            .ok_or_else(|| Error::Services("profile without name".into()))?
            .to_owned(),
    })
}

/// Fetch the profile key pair for signed chat (vanilla
/// `UserApiService.getKeyPair`, `POST /player/certificates`).
pub async fn certificates(e: &Endpoints, access_token: &str) -> Result<ProfileKeys, Error> {
    let auth = format!("Bearer {access_token}");
    let r = http::request(
        "POST",
        &e.mc_certificates,
        &[("Authorization", &auth)],
        Body::Empty,
    )
    .await?;
    if !r.is_success() {
        return Err(services_error("player certificates", &r));
    }
    ProfileKeys::from_certificates_json(&r.json()?)
}

/// `POST /session/minecraft/join` — vanilla
/// `MinecraftSessionService.joinServer(profileId, accessToken, serverId)`.
pub async fn join_server(
    e: &Endpoints,
    access_token: &str,
    uuid: u128,
    server_hash: &str,
) -> Result<(), Error> {
    let body = json!({
        "accessToken": access_token,
        "selectedProfile": uuid_simple(uuid),
        "serverId": server_hash,
    });
    let r = http::request("POST", &e.session_join, &[], Body::Json(&body)).await?;
    if r.is_success() {
        return Ok(());
    }
    // Same wording as the vanilla client's disconnect screens.
    let j: Value = r.json().unwrap_or(Value::Null);
    let err = j["error"].as_str().unwrap_or("");
    let msg = match (r.status, err) {
        (_, "InsufficientPrivilegesException") => {
            "multiplayer is disabled for this account (check Microsoft account settings)".into()
        }
        (_, "UserBannedException") => "this account is banned from multiplayer".into(),
        (401 | 403, _) | (_, "ForbiddenOperationException") => {
            "invalid session (access token rejected; log in again)".into()
        }
        (429, _) => "session server rate limit, try again later".into(),
        _ => format!("join failed: HTTP {} {}", r.status, r.text()),
    };
    Err(Error::Services(msg))
}

fn services_error(what: &str, r: &http::Response) -> Error {
    let j: Value = r.json().unwrap_or(Value::Null);
    let detail = j["errorMessage"]
        .as_str()
        .or_else(|| j["error"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| r.text());
    Error::Services(format!("{what}: HTTP {} {detail}", r.status))
}
