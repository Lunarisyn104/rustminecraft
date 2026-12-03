//! A local stand-in for every remote service in the login chain, for tests:
//! Microsoft OAuth (device code + refresh), Xbox Live user/XSTS tokens,
//! Minecraft services (login_with_xbox, profile, player certificates,
//! publickeys), the session server (join / hasJoined) and the authlib
//! discovery document used by 26.2+ servers.
//!
//!   cargo run --release -p mc-auth --example auth_stub -- --port 8650 --name Stubby
//!
//! The bot side: `Endpoints::with_base("http://127.0.0.1:8650")`.
//! The server side (vanilla, any version 1.21 – 26.3), JVM flags:
//!   -Dminecraft.api.session.host=http://127.0.0.1:8650     (authlib <= 7)
//!   -Dminecraft.api.services.host=http://127.0.0.1:8650
//!   -Dminecraft.api.profiles.host=http://127.0.0.1:8650
//!   -Dminecraft.api.discovery.host=http://127.0.0.1:8650/discovery (authlib >= 9)
//!
//! Profile keys are signed with the stub's own "services" key, which the
//! server fetches from `/publickeys`, so `chat_session_update` is validated
//! end to end exactly like against Mojang.
//!
//! Device-code sign-in is approved automatically on the second poll.
//! `--corrupt-key-signatures` hands out profile keys with a broken Mojang
//! signature: a server must then kick the bot after `chat_session_update`
//! (negative test for the key validation).
//! `--multi`: every device-code login creates a new account (`<name>1`,
//! `<name>2`, ...), approved on the first poll, for load tests.

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use mc_auth::time;
use rand_core::OsRng;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey};
use rsa::signature::{SignatureEncoding, Signer};
use rsa::RsaPrivateKey;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct State {
    base: String,
    name: String,
    multi: bool,
    accounts: usize,
    services_key: RsaPrivateKey,
    profile_key: RsaPrivateKey,
    /// token -> account index.
    issued: HashMap<String, usize>,
    polls: HashMap<String, u32>,
    /// (username, serverId) of joins not yet verified by a server.
    joins: HashSet<(String, String)>,
    counter: u64,
    corrupt_signatures: bool,
}

impl State {
    fn token(&mut self, kind: &str, acct: usize) -> String {
        self.counter += 1;
        let t = format!("{kind}-{}-{}", self.counter, time::now_millis());
        self.issued.insert(t.clone(), acct);
        t
    }

    fn acct(&self, token: Option<&str>) -> Option<usize> {
        self.issued.get(token?).copied()
    }

    fn name(&self, acct: usize) -> String {
        if self.multi {
            format!("{}{}", self.name, acct + 1)
        } else {
            self.name.clone()
        }
    }

    fn uuid(&self, acct: usize) -> u128 {
        use sha1::{Digest, Sha1};
        let h = Sha1::digest(format!("stub:{}", self.name(acct)).as_bytes());
        let mut b = [0u8; 16];
        b.copy_from_slice(&h[..16]);
        b[6] = (b[6] & 0x0F) | 0x40;
        b[8] = (b[8] & 0x3F) | 0x80;
        u128::from_be_bytes(b)
    }

    fn acct_by_name(&self, name: &str) -> Option<usize> {
        (0..self.accounts.max(1)).find(|&a| self.name(a) == name)
    }
}

type Shared = Arc<Mutex<State>>;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut port = 8650u16;
    let mut name = "Stubby".to_owned();
    let mut key_file = PathBuf::from("target/auth-stub/services_key.der");
    let mut corrupt_signatures = false;
    let mut multi = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--port" => port = args.next().unwrap().parse().unwrap(),
            "--name" => name = args.next().unwrap(),
            "--key-file" => key_file = args.next().unwrap().into(),
            "--corrupt-key-signatures" => corrupt_signatures = true,
            "--multi" => multi = true,
            _ => panic!("usage: auth_stub [--port N] [--name NAME] [--key-file PATH] [--corrupt-key-signatures] [--multi]"),
        }
    }
    let services_key = load_or_create_key(&key_file, 4096);
    let profile_key = RsaPrivateKey::new(&mut OsRng, 2048).unwrap();
    let base = format!("http://127.0.0.1:{port}");
    let state = Arc::new(Mutex::new(State {
        base: base.clone(),
        name,
        multi,
        accounts: 0,
        services_key,
        profile_key,
        issued: HashMap::new(),
        polls: HashMap::new(),
        joins: HashSet::new(),
        counter: 0,
        corrupt_signatures,
    }));
    let l = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    println!("auth stub listening on {base}");
    loop {
        let (s, _) = l.accept().await.unwrap();
        let st = state.clone();
        tokio::spawn(async move {
            if let Err(e) = serve(s, st).await {
                eprintln!("stub: {e}");
            }
        });
    }
}

fn load_or_create_key(path: &PathBuf, bits: usize) -> RsaPrivateKey {
    if let Ok(der) = std::fs::read(path) {
        if let Ok(k) = RsaPrivateKey::from_pkcs8_der(&der) {
            return k;
        }
    }
    println!("generating {bits}-bit services key (once) ...");
    let k = RsaPrivateKey::new(&mut OsRng, bits).unwrap();
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(path, k.to_pkcs8_der().unwrap().as_bytes());
    k
}

struct Request {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

async fn serve(mut s: TcpStream, st: Shared) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        let mut b = [0u8; 4096];
        let n = s.read(&mut b).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&b[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut rl = lines.next().unwrap_or("").split_whitespace();
    let method = rl.next().unwrap_or("").to_owned();
    let target = rl.next().unwrap_or("/").to_owned();
    let mut headers = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = buf[head_end..].to_vec();
    while body.len() < len {
        let mut b = [0u8; 4096];
        let n = s.read(&mut b).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&b[..n]);
    }
    let (path, q) = target.split_once('?').unwrap_or((&target, ""));
    let query = parse_form(q);
    let req = Request {
        method,
        path: path.to_owned(),
        query,
        headers,
        body,
    };
    let (status, resp) = {
        let mut st = st.lock().unwrap();
        handle(&req, &mut st)
    };
    println!("stub: {} {} -> {status}", req.method, req.path);
    let body = match &resp {
        Some(v) => v.to_string(),
        None => String::new(),
    };
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        _ => "Not Found",
    };
    let out = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(out.as_bytes()).await?;
    s.shutdown().await
}

fn parse_form(s: &str) -> HashMap<String, String> {
    s.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (url_decode(k), url_decode(v))
        })
        .collect()
}

fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap_or(b'?'));
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn bearer(req: &Request) -> Option<&str> {
    req.headers.get("authorization")?.strip_prefix("Bearer ")
}

fn handle(req: &Request, st: &mut State) -> (u16, Option<Value>) {
    let form = || parse_form(&String::from_utf8_lossy(&req.body));
    let json_body = || serde_json::from_slice::<Value>(&req.body).unwrap_or(Value::Null);
    match (req.method.as_str(), req.path.as_str()) {
        // ---- Microsoft OAuth (live + azure)
        ("POST", "/oauth20_connect.srf" | "/consumers/oauth2/v2.0/devicecode") => {
            let f = form();
            if f.get("client_id").is_none_or(|c| c.is_empty()) || !f.contains_key("scope") {
                return (400, Some(json!({"error": "invalid_request"})));
            }
            let acct = if st.multi { st.accounts } else { 0 };
            st.accounts = st.accounts.max(acct + 1);
            let dc = st.token("dc", acct);
            (
                200,
                Some(json!({
                    "user_code": "STUB1234",
                    "device_code": dc,
                    "verification_uri": format!("{}/link", st.base),
                    "interval": 1,
                    "expires_in": 120,
                })),
            )
        }
        ("POST", "/oauth20_token.srf" | "/consumers/oauth2/v2.0/token") => {
            let f = form();
            let acct = match f.get("grant_type").map(String::as_str) {
                Some("urn:ietf:params:oauth:grant-type:device_code") => {
                    let dc = f.get("device_code").cloned().unwrap_or_default();
                    let Some(a) = st.acct(Some(&dc)) else {
                        return (400, Some(json!({"error": "expired_token"})));
                    };
                    let multi = st.multi;
                    let n = st.polls.entry(dc).or_insert(0);
                    *n += 1;
                    if *n < 2 && !multi {
                        return (400, Some(json!({"error": "authorization_pending"})));
                    }
                    a
                }
                Some("refresh_token") => {
                    let rt = f.get("refresh_token").cloned().unwrap_or_default();
                    match st.acct(Some(&rt)) {
                        Some(a) => a,
                        None => return (400, Some(json!({"error": "invalid_grant"}))),
                    }
                }
                _ => return (400, Some(json!({"error": "unsupported_grant_type"}))),
            };
            let (at, rt) = (st.token("msa", acct), st.token("refresh", acct));
            (
                200,
                Some(
                    json!({"token_type": "bearer", "access_token": at, "refresh_token": rt, "expires_in": 3600}),
                ),
            )
        }
        // ---- Xbox Live
        ("POST", "/user/authenticate") => {
            let j = json_body();
            let ticket = j["Properties"]["RpsTicket"].as_str().unwrap_or("");
            let t = ticket
                .strip_prefix("t=")
                .or_else(|| ticket.strip_prefix("d="));
            let Some(a) = st.acct(t) else {
                return (401, None);
            };
            let tok = st.token("xbl", a);
            (
                200,
                Some(json!({"Token": tok, "DisplayClaims": {"xui": [{"uhs": "stubuhs"}]}})),
            )
        }
        ("POST", "/xsts/authorize") => {
            let j = json_body();
            let a = st.acct(j["Properties"]["UserTokens"][0].as_str());
            let (true, Some(a)) = (j["RelyingParty"] == "rp://api.minecraftservices.com/", a)
            else {
                return (401, Some(json!({"XErr": 2148916233u64})));
            };
            let tok = st.token("xsts", a);
            (
                200,
                Some(json!({"Token": tok, "DisplayClaims": {"xui": [{"uhs": "stubuhs"}]}})),
            )
        }
        // ---- Minecraft services
        ("POST", "/authentication/login_with_xbox") => {
            let j = json_body();
            let id = j["identityToken"].as_str().unwrap_or("");
            let Some(a) = st.acct(id.strip_prefix("XBL3.0 x=stubuhs;")) else {
                return (401, None);
            };
            let tok = st.token("mc", a);
            (
                200,
                Some(json!({"access_token": tok, "expires_in": 86400, "token_type": "Bearer"})),
            )
        }
        ("GET", "/minecraft/profile") => {
            let Some(a) = st.acct(bearer(req)) else {
                return (401, None);
            };
            (
                200,
                Some(
                    json!({"id": format!("{:032x}", st.uuid(a)), "name": st.name(a), "skins": [], "capes": []}),
                ),
            )
        }
        ("POST", "/player/certificates") => {
            let Some(a) = st.acct(bearer(req)) else {
                return (401, None);
            };
            let expires = time::now_millis() + 48 * 3600 * 1000;
            let public_der = st.profile_key.to_public_key().to_public_key_der().unwrap();
            let private_der = st.profile_key.to_pkcs8_der().unwrap();
            let mut payload = Vec::new();
            payload.extend_from_slice(&st.uuid(a).to_be_bytes());
            payload.extend_from_slice(&expires.to_be_bytes());
            payload.extend_from_slice(public_der.as_bytes());
            let mut sig = SigningKey::<sha1::Sha1>::new(st.services_key.clone())
                .sign(&payload)
                .to_vec();
            if st.corrupt_signatures {
                sig[10] ^= 0x55;
            }
            (
                200,
                Some(json!({
                    "keyPair": {
                        "privateKey": format!("-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----\n", B64.encode(private_der.as_bytes())),
                        "publicKey": format!("-----BEGIN RSA PUBLIC KEY-----\n{}\n-----END RSA PUBLIC KEY-----\n", B64.encode(public_der.as_bytes())),
                    },
                    "publicKeySignature": B64.encode(&sig),
                    "publicKeySignatureV2": B64.encode(&sig),
                    "expiresAt": time::format_rfc3339_millis(expires),
                    "refreshedAfter": time::format_rfc3339_millis(expires - 8 * 3600 * 1000),
                })),
            )
        }
        ("GET", "/publickeys") => {
            let der = st.services_key.to_public_key().to_public_key_der().unwrap();
            let k = json!([{"publicKey": B64.encode(der.as_bytes())}]);
            (
                200,
                Some(json!({"profilePropertyKeys": k, "playerCertificateKeys": k})),
            )
        }
        // ---- session server
        ("POST", "/session/minecraft/join") => {
            let j = json_body();
            let Some(a) = st.acct(j["accessToken"].as_str()) else {
                return (
                    403,
                    Some(
                        json!({"error": "ForbiddenOperationException", "path": "/session/minecraft/join"}),
                    ),
                );
            };
            if j["selectedProfile"] != format!("{:032x}", st.uuid(a)).as_str() {
                return (403, Some(json!({"error": "ForbiddenOperationException"})));
            }
            let sid = j["serverId"].as_str().unwrap_or("").to_owned();
            let name = st.name(a);
            println!("stub: join {name} serverId={sid}");
            st.joins.insert((name, sid));
            (204, None)
        }
        ("GET", "/session/minecraft/hasJoined") => {
            let user = req.query.get("username").cloned().unwrap_or_default();
            let sid = req.query.get("serverId").cloned().unwrap_or_default();
            match (
                st.joins.remove(&(user.clone(), sid.clone())),
                st.acct_by_name(&user),
            ) {
                (true, Some(a)) => {
                    println!("stub: hasJoined {user} ok");
                    (
                        200,
                        Some(
                            json!({"id": format!("{:032x}", st.uuid(a)), "name": user, "properties": []}),
                        ),
                    )
                }
                _ => {
                    println!("stub: hasJoined {user} serverId={sid}: no matching join");
                    (204, None)
                }
            }
        }
        // ---- authlib >= 9 service discovery
        ("GET", "/discovery") => {
            let b = &st.base;
            let ep = |pairs: &[(&str, String)]| {
                let m: serde_json::Map<String, Value> = pairs
                    .iter()
                    .map(|(k, u)| (k.to_string(), json!({"uri": u, "validUris": [u]})))
                    .collect();
                json!({ "endpoints": m })
            };
            let d = json!({
                "product": "minecraft",
                "authentication": ep(&[("getPublicKeys", format!("{b}/publickeys"))]),
                "session": ep(&[
                    ("join", format!("{b}/session/minecraft/join")),
                    ("verify", format!("{b}/session/minecraft/hasJoined")),
                    ("getProfileById", format!("{b}/session/minecraft/profile")),
                ]),
                "player": ep(&[("getKeyPair", format!("{b}/player/certificates"))]),
                "profiles": ep(&[
                    ("getByName", format!("{b}/users/profiles/minecraft")),
                    ("getManyByName", format!("{b}/profiles/minecraft")),
                    ("getTexture", "http://textures.minecraft.net/texture/".to_owned()),
                ]),
                "telemetry": ep(&[]),
            });
            (
                200,
                Some(json!({"environment": "properties", "product": "minecraft", "discovery": d})),
            )
        }
        _ => (404, Some(json!({"error": "NotFound", "path": req.path}))),
    }
}
