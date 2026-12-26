use super::{Shared, authorized, refuse, same};
use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use axum::{
    Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use totp_rs::{Secret, Totp};

const WINDOW: Duration = Duration::from_secs(60);
const SESSION_TTL: Duration = Duration::from_secs(12 * 60 * 60);

#[derive(Clone, Deserialize, Serialize)]
struct Account {
    username: String,
    hash: String,
    totp: Option<String>,
    #[serde(default)]
    last_step: Option<u64>,
}

#[derive(Default)]
struct Attempts {
    window: Option<Instant>,
    total: u8,
    peers: HashMap<IpAddr, u8>,
}

impl Attempts {
    fn take(&mut self, peer: IpAddr, now: Instant) -> Result<(), u64> {
        let start = self
            .window
            .filter(|start| now.duration_since(*start) < WINDOW);
        let start = start.unwrap_or_else(|| {
            *self = Self {
                window: Some(now),
                ..Self::default()
            };
            now
        });
        if self.total >= 30 || self.peers.get(&peer).copied().unwrap_or_default() >= 5 {
            return Err(WINDOW.saturating_sub(now.duration_since(start)).as_secs() + 1);
        }
        self.total += 1;
        *self.peers.entry(peer).or_default() += 1;
        Ok(())
    }
}

pub(super) struct Auth {
    path: PathBuf,
    _lock: File,
    account: Option<Account>,
    sessions: HashMap<String, Instant>,
    attempts: Attempts,
}

impl Auth {
    pub(super) fn load() -> anyhow::Result<Self> {
        let dir = crate::config::global_dir()
            .ok_or_else(|| anyhow::anyhow!("No MAGE configuration directory"))?;
        Self::load_from(&dir)
    }

    fn load_from(dir: &std::path::Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("web-account.lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock).map_err(|e| {
            anyhow::anyhow!("Could not lock the web account. Is another MAGE web UI running? {e}")
        })?;
        let path = dir.join("web-account.json");
        let account = match std::fs::read_to_string(&path) {
            Ok(text) => Some(serde_json::from_str(&text)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            path,
            _lock: lock,
            account,
            sessions: HashMap::new(),
            attempts: Attempts::default(),
        })
    }

    pub(super) fn configured(&self) -> bool {
        self.account.is_some()
    }

    pub(super) fn accepts(&self, headers: &HeaderMap, bootstrap: &str) -> bool {
        let cookie = session_cookie(headers);
        if self.configured() {
            return cookie.is_some_and(|t| {
                self.sessions
                    .get(t)
                    .is_some_and(|end| *end > Instant::now())
            });
        }
        let bearer = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        [bearer, cookie]
            .into_iter()
            .flatten()
            .any(|token| same(token.as_bytes(), bootstrap.as_bytes()))
    }

    fn save(&mut self, account: Account) -> anyhow::Result<()> {
        let mut tmp =
            tempfile::NamedTempFile::new_in(self.path.parent().expect("account directory"))?;
        serde_json::to_writer(&mut tmp, &account)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.path)?;
        self.account = Some(account);
        Ok(())
    }

    fn issue(&mut self, secure: bool) -> Response {
        let now = Instant::now();
        self.sessions.retain(|_, end| *end > now);
        if self.sessions.len() >= 64
            && let Some(oldest) = self
                .sessions
                .iter()
                .min_by_key(|(_, end)| *end)
                .map(|(t, _)| t.clone())
        {
            self.sessions.remove(&oldest);
        }
        let token = super::new_token();
        self.sessions.insert(token.clone(), now + SESSION_TTL);
        (
            [(
                header::SET_COOKIE,
                cookie(&token, SESSION_TTL.as_secs(), secure),
            )],
            StatusCode::NO_CONTENT,
        )
            .into_response()
    }
}

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|value| value.trim().strip_prefix("mage_token="))
}

pub(super) fn cookie(value: &str, seconds: u64, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!("mage_token={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={seconds}{secure}")
}

fn totp(secret: &str) -> Option<Totp> {
    totp_rs::Builder::new()
        .with_secret(Secret::try_from_base32(secret).ok()?)
        .build()
        .ok()
}

fn safe_transport(shared: &Shared, peer: SocketAddr) -> bool {
    shared.https || peer.ip().is_loopback()
}

fn error(status: StatusCode, message: &'static str) -> Response {
    (status, message).into_response()
}

fn transport_required() -> Response {
    error(
        StatusCode::FORBIDDEN,
        "Use HTTPS to send credentials over the network.",
    )
}

pub(super) async fn settings(State(shared): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    let auth = shared.auth.lock().unwrap();
    if !auth.accepts(&headers, &shared.token) {
        return refuse();
    }
    Json(json!({
        "username": auth.account.as_ref().map(|a| a.username.as_str()),
        "totp": auth.account.as_ref().is_some_and(|a| a.totp.is_some()),
    }))
    .into_response()
}

pub(super) async fn enrollment(
    State(shared): State<Arc<Shared>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if !safe_transport(&shared, peer) {
        return transport_required();
    }
    if !authorized(&headers, &shared) {
        return refuse();
    }
    Json(json!({"secret": Secret::generate().to_base32()})).into_response()
}

#[derive(Deserialize)]
pub(super) struct Credentials {
    username: String,
    password: String,
    #[serde(default)]
    code: String,
}

fn attempt(shared: &Shared, peer: IpAddr) -> Result<(), u64> {
    shared
        .auth
        .lock()
        .unwrap()
        .attempts
        .take(peer, Instant::now())
}

fn limited(seconds: u64) -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::RETRY_AFTER, seconds.to_string())],
        "Too many attempts. Try again shortly.",
    )
        .into_response()
}

fn invalid() -> Response {
    error(
        StatusCode::UNAUTHORIZED,
        "Invalid username, password, or authenticator code.",
    )
}

fn password_matches(account: &Account, password: &str) -> bool {
    password.len() <= 1024
        && PasswordHash::new(&account.hash).is_ok_and(|hash| {
            Argon2::default()
                .verify_password(password.as_bytes(), &hash)
                .is_ok()
        })
}

fn second_factor(account: &Account, code: &str) -> Option<Option<u64>> {
    let Some(secret) = &account.totp else {
        return Some(None);
    };
    let step = totp(secret)?.check_current(code.trim())?;
    if account.last_step.is_some_and(|last| last >= step) {
        return None;
    }
    Some(Some(step))
}

pub(super) async fn login(
    State(shared): State<Arc<Shared>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(input): Json<Credentials>,
) -> Response {
    if !safe_transport(&shared, peer) {
        return transport_required();
    }
    if let Err(seconds) = attempt(&shared, peer.ip()) {
        return limited(seconds);
    }
    blocking(move || {
        let Some(account) = shared.auth.lock().unwrap().account.clone() else {
            return invalid();
        };
        if !password_matches(&account, &input.password)
            || !same(
                account.username.as_bytes(),
                input.username.trim().as_bytes(),
            )
        {
            return invalid();
        }
        let mut auth = shared.auth.lock().unwrap();
        let Some(mut current) = auth.account.clone().filter(|a| a.hash == account.hash) else {
            return invalid();
        };
        let Some(step) = second_factor(&current, &input.code) else {
            return invalid();
        };
        if step.is_some() {
            current.last_step = step;
            if auth.save(current).is_err() {
                return storage_error();
            }
        }
        auth.issue(shared.https)
    })
    .await
}

#[derive(Deserialize)]
pub(super) struct Update {
    username: String,
    password: String,
    #[serde(default)]
    current_password: String,
    #[serde(default)]
    current_code: String,
    secret: Option<String>,
    code: Option<String>,
    #[serde(default)]
    disable_totp: bool,
}

fn storage_error() -> Response {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Could not save web account settings.",
    )
}

async fn blocking(f: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|_| storage_error())
}

pub(super) async fn update(
    State(shared): State<Arc<Shared>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(input): Json<Update>,
) -> Response {
    if !safe_transport(&shared, peer) {
        return transport_required();
    }
    if !authorized(&headers, &shared) {
        return refuse();
    }
    if let Err(seconds) = attempt(&shared, peer.ip()) {
        return limited(seconds);
    }
    blocking(move || {
        let old = shared.auth.lock().unwrap().account.clone();
        if old
            .as_ref()
            .is_some_and(|a| !password_matches(a, &input.current_password))
        {
            return invalid();
        }
        let username = input.username.trim();
        if username.is_empty()
            || username.len() > 128
            || username.chars().any(char::is_control)
            || !(12..=1024).contains(&input.password.len())
        {
            return error(
                StatusCode::BAD_REQUEST,
                "Enter a username and a password of at least 12 bytes.",
            );
        }
        let salt =
            SaltString::encode_b64(uuid::Uuid::new_v4().as_bytes()).expect("valid salt size");
        let Ok(hash) = Argon2::default().hash_password(input.password.as_bytes(), &salt) else {
            return storage_error();
        };
        let mut auth = shared.auth.lock().unwrap();
        if !auth.accepts(&headers, &shared.token)
            || auth.account.as_ref().map(|a| &a.hash) != old.as_ref().map(|a| &a.hash)
        {
            return refuse();
        }
        let old_step = if let Some(current) = &auth.account {
            let Some(step) = second_factor(current, &input.current_code) else {
                return invalid();
            };
            step
        } else {
            None
        };
        let (totp, last_step) = if let Some(secret) = input.secret {
            let Some(step) =
                self::totp(&secret).and_then(|t| t.check_current(input.code.as_deref()?.trim()))
            else {
                return error(
                    StatusCode::BAD_REQUEST,
                    "The new authenticator code is incorrect.",
                );
            };
            (Some(secret), Some(step))
        } else if input.disable_totp {
            (None, None)
        } else {
            (old.and_then(|a| a.totp), old_step)
        };
        let account = Account {
            username: username.into(),
            hash: hash.to_string(),
            totp,
            last_step,
        };
        if auth.save(account).is_err() {
            return storage_error();
        }
        auth.sessions.clear();
        auth.issue(shared.https)
    })
    .await
}

pub(super) async fn logout(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(_): Json<serde_json::Value>,
) -> Response {
    if let Some(token) = session_cookie(&headers) {
        shared.auth.lock().unwrap().sessions.remove(token);
    }
    (
        [(header::SET_COOKIE, cookie("", 0, shared.https))],
        StatusCode::NO_CONTENT,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_each_peer_and_the_whole_listener() {
        let mut attempts = Attempts::default();
        let now = Instant::now();
        for n in 1..=6 {
            let peer = IpAddr::from([192, 0, 2, n]);
            for _ in 0..5 {
                assert!(attempts.take(peer, now).is_ok());
            }
            assert!(attempts.take(peer, now).is_err());
        }
        let other = IpAddr::from([192, 0, 2, 7]);
        assert!(attempts.take(other, now).is_err());
        assert!(attempts.take(other, now + WINDOW).is_ok());
    }

    #[test]
    fn credentials_and_used_authenticator_step_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut auth = Auth::load_from(dir.path()).unwrap();
        assert!(Auth::load_from(dir.path()).is_err());
        let secret = Secret::generate().to_base32();
        let code = totp(&secret).unwrap().generate_current().to_string();
        let password = "a unique test passphrase";
        let hash = Argon2::default()
            .hash_password(
                password.as_bytes(),
                &SaltString::encode_b64(uuid::Uuid::new_v4().as_bytes()).unwrap(),
            )
            .unwrap()
            .to_string();
        let mut account = Account {
            username: "test".into(),
            hash,
            totp: Some(secret),
            last_step: None,
        };
        account.last_step = second_factor(&account, &code).unwrap();
        assert!(account.last_step.is_some());
        auth.save(account).unwrap();
        drop(auth);
        let auth = Auth::load_from(dir.path()).unwrap();
        let account = auth.account.as_ref().unwrap();
        assert!(password_matches(account, password));
        assert!(!password_matches(account, "incorrect"));
        assert!(second_factor(account, &code).is_none());
        assert!(
            !std::fs::read_to_string(&auth.path)
                .unwrap()
                .contains(password)
        );
    }
}
