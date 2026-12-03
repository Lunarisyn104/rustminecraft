//! On-disk account cache and the high-level "give me a session" API.
//!
//! The file (default `~/.config/rustminecraft/accounts.json`, mode 0600)
//! holds per account: the Microsoft refresh token, the current Minecraft
//! access token, the profile and the profile key pair. Signing in is needed
//! once; after that [`AccountStore::session`] refreshes whatever expired.

use crate::msa::{self, DeviceCode, MsaConfig, MsaFlow};
use crate::services::{self, McToken};
use crate::{keys::ProfileKeys, parse_uuid, time, uuid_simple, xbox, Endpoints, Error, Session};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Refresh the game token when less than this is left (tokens last 24 h).
const TOKEN_MARGIN_SECS: u64 = 30 * 60;

#[derive(Debug, Clone)]
pub struct StoredAccount {
    pub flow: MsaFlow,
    pub client_id: String,
    pub refresh_token: String,
    pub mc_token: String,
    /// Unix seconds.
    pub mc_expires_at: u64,
    pub uuid: u128,
    pub name: String,
    pub keys: Option<ProfileKeys>,
}

impl StoredAccount {
    fn to_json(&self) -> Value {
        let mut j = json!({
            "flow": self.flow.name(),
            "client_id": self.client_id,
            "refresh_token": self.refresh_token,
            "mc_token": self.mc_token,
            "mc_expires_at": self.mc_expires_at,
            "uuid": uuid_simple(self.uuid),
            "name": self.name,
        });
        if let Some(k) = &self.keys {
            j["keys"] = k.to_json();
        }
        j
    }

    fn from_json(j: &Value) -> Result<Self, Error> {
        let s = |k: &str| {
            j[k].as_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::Store(format!("missing {k}")))
        };
        Ok(Self {
            flow: MsaFlow::from_name(&s("flow")?).ok_or_else(|| Error::Store("bad flow".into()))?,
            client_id: s("client_id")?,
            refresh_token: s("refresh_token")?,
            mc_token: s("mc_token")?,
            mc_expires_at: j["mc_expires_at"].as_u64().unwrap_or(0),
            uuid: parse_uuid(&s("uuid")?).ok_or_else(|| Error::Store("bad uuid".into()))?,
            name: s("name")?,
            // A broken key entry is not fatal: keys are fetched again.
            keys: j.get("keys").and_then(|k| ProfileKeys::from_json(k).ok()),
        })
    }

    fn msa_config(&self) -> MsaConfig {
        MsaConfig {
            flow: self.flow,
            client_id: self.client_id.clone(),
        }
    }
}

pub struct AccountStore {
    path: Option<PathBuf>,
    endpoints: Arc<Endpoints>,
    accounts: BTreeMap<String, StoredAccount>,
}

impl AccountStore {
    /// `$RUSTMINECRAFT_ACCOUNTS`, else `$XDG_CONFIG_HOME/rustminecraft/accounts.json`,
    /// else `~/.config/rustminecraft/accounts.json`.
    pub fn default_path() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("RUSTMINECRAFT_ACCOUNTS") {
            return Some(p.into());
        }
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("rustminecraft").join("accounts.json"))
    }

    /// Load the cache at `path` (a missing file is an empty cache).
    pub fn open(path: impl Into<PathBuf>, endpoints: Endpoints) -> Result<Self, Error> {
        let path = path.into();
        let mut accounts = BTreeMap::new();
        match std::fs::read(&path) {
            Ok(data) => {
                let j: Value = serde_json::from_slice(&data)
                    .map_err(|e| Error::Store(format!("{}: {e}", path.display())))?;
                if let Some(m) = j["accounts"].as_object() {
                    for (label, a) in m {
                        let acc = StoredAccount::from_json(a)
                            .map_err(|e| Error::Store(format!("account {label:?}: {e}")))?;
                        accounts.insert(label.clone(), acc);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::Store(format!("{}: {e}", path.display()))),
        }
        Ok(Self {
            path: Some(path),
            endpoints: Arc::new(endpoints),
            accounts,
        })
    }

    /// A cache that is never written to disk.
    pub fn in_memory(endpoints: Endpoints) -> Self {
        Self {
            path: None,
            endpoints: Arc::new(endpoints),
            accounts: BTreeMap::new(),
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn endpoints(&self) -> &Arc<Endpoints> {
        &self.endpoints
    }

    pub fn accounts(&self) -> impl Iterator<Item = (&str, &StoredAccount)> {
        self.accounts.iter().map(|(k, v)| (k.as_str(), v))
    }

    pub fn remove(&mut self, label: &str) -> Result<bool, Error> {
        let had = self.accounts.remove(label).is_some();
        if had {
            self.save()?;
        }
        Ok(had)
    }

    pub fn save(&self) -> Result<(), Error> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut m = Map::new();
        for (label, a) in &self.accounts {
            m.insert(label.clone(), a.to_json());
        }
        let data = serde_json::to_vec_pretty(&json!({ "accounts": m }))
            .map_err(|e| Error::Store(e.to_string()))?;
        let err = |e: std::io::Error| Error::Store(format!("{}: {e}", path.display()));
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(err)?;
        }
        // Write a private temp file, then rename over the old one.
        let tmp = path.with_extension("json.tmp");
        {
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
            use std::io::Write;
            let mut f = opts.open(&tmp).map_err(err)?;
            f.write_all(&data).map_err(err)?;
            f.sync_all().map_err(err)?;
        }
        std::fs::rename(&tmp, path).map_err(err)
    }

    /// Sign in a new account (or re-sign an existing label) with the
    /// device-code flow. `show_code` is called once with what the user must do.
    pub async fn login(
        &mut self,
        label: &str,
        msa_cfg: MsaConfig,
        show_code: impl FnOnce(&DeviceCode),
    ) -> Result<Session, Error> {
        let e = self.endpoints.clone();
        let code = msa::request_device_code(&e, &msa_cfg).await?;
        show_code(&code);
        let msa_token = msa::poll_device_code(&e, &msa_cfg, &code).await?;
        let mc = minecraft_token(&e, msa_cfg.flow, &msa_token.access_token).await?;
        let profile = services::profile(&e, &mc.access_token).await?;
        let keys = services::certificates(&e, &mc.access_token).await.ok();
        let acc = StoredAccount {
            flow: msa_cfg.flow,
            client_id: msa_cfg.client_id,
            refresh_token: msa_token.refresh_token,
            mc_token: mc.access_token,
            mc_expires_at: mc.expires_at,
            uuid: profile.uuid,
            name: profile.name,
            keys,
        };
        let session = self.session_for(&acc);
        self.accounts.insert(label.to_owned(), acc);
        self.save()?;
        Ok(session)
    }

    /// A ready-to-use session for a saved account, refreshing the game token
    /// and the profile keys when needed (and saving the cache if anything
    /// changed).
    pub async fn session(&mut self, label: &str) -> Result<Session, Error> {
        let e = self.endpoints.clone();
        let mut acc = self
            .accounts
            .get(label)
            .cloned()
            .ok_or_else(|| Error::UnknownAccount(label.to_owned()))?;
        let mut changed = false;

        if time::now_secs() + TOKEN_MARGIN_SECS >= acc.mc_expires_at {
            let cfg = acc.msa_config();
            let msa_token = msa::refresh(&e, &cfg, &acc.refresh_token).await?;
            acc.refresh_token = msa_token.refresh_token;
            let mc = minecraft_token(&e, acc.flow, &msa_token.access_token).await?;
            acc.mc_token = mc.access_token;
            acc.mc_expires_at = mc.expires_at;
            let profile = services::profile(&e, &acc.mc_token).await?;
            acc.uuid = profile.uuid;
            acc.name = profile.name;
            changed = true;
        }

        // Keys: like vanilla, fetch a new pair after `refreshedAfter`; keep a
        // still-valid old pair if that fails.
        let need_keys = acc
            .keys
            .as_ref()
            .is_none_or(|k| k.should_refresh() || k.expired(60_000));
        if need_keys {
            match services::certificates(&e, &acc.mc_token).await {
                Ok(k) => {
                    acc.keys = Some(k);
                    changed = true;
                }
                Err(_) if acc.keys.as_ref().is_some_and(|k| !k.expired(60_000)) => {}
                Err(_) => {
                    changed |= acc.keys.take().is_some();
                }
            }
        }

        let session = self.session_for(&acc);
        if changed {
            self.accounts.insert(label.to_owned(), acc);
            self.save()?;
        }
        Ok(session)
    }

    fn session_for(&self, acc: &StoredAccount) -> Session {
        Session {
            name: acc.name.clone(),
            uuid: acc.uuid,
            access_token: acc.mc_token.clone(),
            expires_at: acc.mc_expires_at,
            keys: acc.keys.clone().map(Arc::new),
            endpoints: self.endpoints.clone(),
        }
    }
}

/// Microsoft access token -> Xbox user token -> XSTS -> Minecraft token.
async fn minecraft_token(e: &Endpoints, flow: MsaFlow, msa_access: &str) -> Result<McToken, Error> {
    let user = xbox::user_token(e, flow, msa_access).await?;
    let xsts = xbox::xsts_token(e, &user).await?;
    services::login_with_xbox(e, &xsts).await
}
