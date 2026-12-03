//! Xbox Live: Microsoft token -> Xbox user token -> XSTS token for the
//! Minecraft services relying party.

use crate::http::{self, Body};
use crate::msa::MsaFlow;
use crate::{Endpoints, Error};
use serde_json::{json, Value};

const MC_RELYING_PARTY: &str = "rp://api.minecraftservices.com/";

#[derive(Debug, Clone)]
pub struct XstsToken {
    pub token: String,
    /// User hash (`uhs`), needed for the `XBL3.0` identity token.
    pub user_hash: String,
}

const HEADERS: &[(&str, &str)] = &[("x-xbl-contract-version", "1")];

pub async fn user_token(
    e: &Endpoints,
    flow: MsaFlow,
    msa_access_token: &str,
) -> Result<String, Error> {
    let body = json!({
        "Properties": {
            "AuthMethod": "RPS",
            "SiteName": "user.auth.xboxlive.com",
            "RpsTicket": format!("{}{}", flow.rps_prefix(), msa_access_token),
        },
        "RelyingParty": "http://auth.xboxlive.com",
        "TokenType": "JWT",
    });
    let r = http::request("POST", &e.xbox_user_auth, HEADERS, Body::Json(&body)).await?;
    if !r.is_success() {
        return Err(xbox_error(&r));
    }
    let j = r.json()?;
    j["Token"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::Xbox("user token response without Token".into()))
}

pub async fn xsts_token(e: &Endpoints, user_token: &str) -> Result<XstsToken, Error> {
    let body = json!({
        "Properties": {
            "SandboxId": "RETAIL",
            "UserTokens": [user_token],
        },
        "RelyingParty": MC_RELYING_PARTY,
        "TokenType": "JWT",
    });
    let r = http::request("POST", &e.xsts_authorize, HEADERS, Body::Json(&body)).await?;
    if !r.is_success() {
        return Err(xbox_error(&r));
    }
    let j = r.json()?;
    let token = j["Token"]
        .as_str()
        .ok_or_else(|| Error::Xbox("XSTS response without Token".into()))?;
    let uhs = j["DisplayClaims"]["xui"][0]["uhs"]
        .as_str()
        .ok_or_else(|| Error::Xbox("XSTS response without user hash".into()))?;
    Ok(XstsToken {
        token: token.to_owned(),
        user_hash: uhs.to_owned(),
    })
}

fn xbox_error(r: &http::Response) -> Error {
    let j: Value = r.json().unwrap_or(Value::Null);
    let xerr = j["XErr"].as_u64().unwrap_or(0);
    let msg = match xerr {
        2148916227 => "this account is banned from Xbox Live",
        2148916233 => "this Microsoft account has no Xbox profile (sign in on xbox.com once)",
        2148916235 => "Xbox Live is not available in this account's country",
        2148916236 | 2148916237 => "this account needs adult verification (South Korea)",
        2148916238 => "child account: an adult must add it to a Microsoft family",
        _ => "",
    };
    if msg.is_empty() {
        Error::Xbox(format!("HTTP {} {}", r.status, r.text()))
    } else {
        Error::Xbox(format!("{msg} (XErr {xerr})"))
    }
}
