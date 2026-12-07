//! The web app at `/ductbridge/`: one embedded page (scene editor,
//! MySleep$aver and MyFan settings, status) and its login.
//!
//! Login: the first visit asks for a username and password
//! (`POST /ductbridge/setup`), stored as an Argon2id hash in the auth file
//! (default `/var/lib/ductbridge/web_auth.json`, mode 0600). Later visits
//! log in (`POST /ductbridge/login`) and get a session cookie (HttpOnly,
//! SameSite=Strict, 30 days; sessions are kept in memory, so a restart
//! logs everyone out). Everything else under `/ductbridge/` needs that
//! cookie, except `/ductbridge/capabilities` (what the system offers). POST bodies must be JSON, which a cross-site form cannot send.
//! With config `web_auth = off` there is no login at all.
//!
//! The tablet API (`/getSystemData`, `/setAircon`, scenes, …) stays open,
//! as on the original tablet: phone apps and Home Assistant do not log in.
//!
//! [`Web::route`] is pure apart from the auth file write and the 1 s
//! delay after a failed login.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use argon2::password_hash::rand_core::{OsRng, RngCore};
use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::http::{Reply, Request};
use crate::{log_info, log_warn};

pub const COOKIE: &str = "ductbridge_session";
const SESSION_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
const MAX_SESSIONS: usize = 32;
/// Failed logins allowed per [`FAIL_WINDOW`] before logins are refused.
const MAX_FAILURES: usize = 10;
const FAIL_WINDOW: Duration = Duration::from_secs(600);
const MIN_PASSWORD: usize = 8;
const MAX_PASSWORD: usize = 128;
const MAX_USER: usize = 32;

const PAGE: &str = include_str!("web/index.html");

/// Is this a web app path (served by [`Web::route`])?
pub fn is_web(path: &str) -> bool {
    path == "/ductbridge" || path.starts_with("/ductbridge/")
}

/// What the auth file holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credentials {
    pub user: String,
    /// Argon2id PHC string (includes salt and parameters).
    pub hash: String,
}

#[derive(Debug, Default)]
struct Inner {
    creds: Option<Credentials>,
    /// The auth file exists but cannot be read: no setup, no login.
    broken: Option<String>,
    sessions: HashMap<String, Instant>,
    failures: Vec<Instant>,
}

#[derive(Debug)]
pub struct Web {
    enabled: bool,
    /// Where credentials are saved (`None`: kept in memory only, tests).
    file: Option<PathBuf>,
    inner: Mutex<Inner>,
}

fn lock(m: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Web {
    /// No login (config `web_auth = off`).
    pub fn off() -> Web {
        Web {
            enabled: false,
            file: None,
            inner: Mutex::default(),
        }
    }

    /// Login required; credentials from `file` (none yet: first visit sets
    /// them up).
    pub fn new(file: Option<PathBuf>) -> Web {
        let mut inner = Inner::default();
        if let Some(f) = &file {
            match load(f) {
                Ok(c) => inner.creds = c,
                Err(e) => {
                    log_warn!("web app: {e}; delete it to set up a new login");
                    inner.broken = Some(e);
                }
            }
        }
        Web {
            enabled: true,
            file,
            inner: Mutex::new(inner),
        }
    }

    /// Login required, with these credentials (tests).
    pub fn with_credentials(creds: Option<Credentials>) -> Web {
        let web = Web::new(None);
        lock(&web.inner).creds = creds;
        web
    }

    fn session(req: &Request) -> Option<&str> {
        req.cookie
            .split(';')
            .filter_map(|c| c.trim().split_once('='))
            .find(|(k, _)| *k == COOKIE)
            .map(|(_, v)| v)
    }

    fn authorised(&self, req: &Request, now: Instant) -> bool {
        if !self.enabled {
            return true;
        }
        let Some(tok) = Self::session(req) else {
            return false;
        };
        let mut inner = lock(&self.inner);
        inner.sessions.retain(|_, exp| *exp > now);
        inner.sessions.contains_key(tok)
    }

    /// A new session and its Set-Cookie header value.
    fn new_session(inner: &mut Inner, now: Instant) -> String {
        let mut b = [0u8; 32];
        OsRng.fill_bytes(&mut b);
        let tok: String = b.iter().map(|x| format!("{x:02x}")).collect();
        inner.sessions.retain(|_, exp| *exp > now);
        if inner.sessions.len() >= MAX_SESSIONS {
            let oldest = inner
                .sessions
                .iter()
                .min_by_key(|(_, e)| **e)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                inner.sessions.remove(&k);
            }
        }
        inner.sessions.insert(tok.clone(), now + SESSION_TTL);
        format!(
            "{COOKIE}={tok}; Path=/ductbridge; HttpOnly; SameSite=Strict; Max-Age={}",
            SESSION_TTL.as_secs()
        )
    }

    fn status(&self, req: &Request, now: Instant) -> Value {
        if !self.enabled {
            return json!({"auth": "off"});
        }
        let ok = self.authorised(req, now);
        let inner = lock(&self.inner);
        if inner.broken.is_some() {
            return json!({"auth": "broken"});
        }
        match &inner.creds {
            None => json!({"auth": "setup"}),
            Some(c) if ok => json!({"auth": "ok", "user": c.user}),
            Some(_) => json!({"auth": "login"}),
        }
    }

    /// Handle a web app request; `api` answers the API paths under
    /// `/ductbridge/` (settings, status, …) once the request is authorised.
    pub fn route(
        &self,
        req: &Request,
        now: Instant,
        api: impl FnOnce(&Request) -> (u16, String),
    ) -> Reply {
        let post = req.method == "POST";
        match (req.path.as_str(), post) {
            ("/ductbridge", false) => Reply {
                status: 302,
                content_type: "text/plain",
                body: String::new(),
                headers: vec![("Location", "/ductbridge/".into())],
            },
            ("/ductbridge/", false) => Reply {
                status: 200,
                content_type: "text/html; charset=utf-8",
                body: PAGE.to_string(),
                headers: vec![
                    (
                        "Content-Security-Policy",
                        "default-src 'self'; script-src 'self' 'unsafe-inline'; \
                         style-src 'self' 'unsafe-inline'; frame-ancestors 'none'"
                            .into(),
                    ),
                    ("X-Frame-Options", "DENY".into()),
                    ("Cache-Control", "no-store".into()),
                ],
            },
            ("/ductbridge/auth", false) => Reply::json(200, self.status(req, now).to_string()),
            // What the system offers, for the companion app's controls: no
            // login, like the tablet API it goes with.
            ("/ductbridge/capabilities", false) => {
                let (status, body) = api(req);
                Reply::json(status, body)
            }
            (
                p @ ("/ductbridge/setup"
                | "/ductbridge/login"
                | "/ductbridge/logout"
                | "/ductbridge/password"),
                true,
            ) => {
                if !self.enabled {
                    return err(400, "login is switched off (web_auth = off)");
                }
                if !req.content_type.starts_with("application/json") {
                    return err(415, "send JSON");
                }
                let body: Value = match serde_json::from_str(&req.body) {
                    Ok(v) => v,
                    Err(_) => return err(400, "invalid JSON"),
                };
                let field = |k: &str| body.get(k).and_then(Value::as_str).unwrap_or("");
                match p {
                    "/ductbridge/setup" => self.setup(field("user"), field("password"), now),
                    "/ductbridge/login" => self.login(field("user"), field("password"), now),
                    "/ductbridge/logout" => {
                        if let Some(tok) = Self::session(req) {
                            lock(&self.inner).sessions.remove(tok);
                        }
                        let mut r = Reply::json(200, json!({"ack": true}).to_string());
                        r.headers.push((
                            "Set-Cookie",
                            format!(
                                "{COOKIE}=; Path=/ductbridge; HttpOnly; SameSite=Strict; Max-Age=0"
                            ),
                        ));
                        r
                    }
                    _ => {
                        if !self.authorised(req, now) {
                            return err(401, "login required");
                        }
                        self.change_password(
                            field("password"),
                            field("newPassword"),
                            Self::session(req).unwrap_or(""),
                        )
                    }
                }
            }
            (_, true) => err(405, "use GET"),
            _ => {
                if !self.authorised(req, now) {
                    return err(401, "login required");
                }
                let (status, body) = api(req);
                Reply::json(status, body)
            }
        }
    }

    fn setup(&self, user: &str, password: &str, now: Instant) -> Reply {
        if let Err(e) = check_new(user, password) {
            return err(400, &e);
        }
        {
            let inner = lock(&self.inner);
            if inner.broken.is_some() {
                return err(
                    409,
                    "the auth file cannot be read; delete it on the Pi first",
                );
            }
            if inner.creds.is_some() {
                return err(409, "a login is already set up");
            }
        }
        // Hashing takes a moment: not under the lock.
        let creds = match hash(password) {
            Ok(h) => Credentials {
                user: user.to_string(),
                hash: h,
            },
            Err(e) => return err(500, &e),
        };
        let mut inner = lock(&self.inner);
        if inner.creds.is_some() {
            return err(409, "a login is already set up");
        }
        if let Some(f) = &self.file {
            if let Err(e) = save(f, &creds) {
                log_warn!("web app: {e}");
                return err(500, &e);
            }
        }
        log_info!("web app: login set up for {user:?}");
        inner.creds = Some(creds);
        let cookie = Self::new_session(&mut inner, now);
        let mut r = Reply::json(200, json!({"ack": true}).to_string());
        r.headers.push(("Set-Cookie", cookie));
        r
    }

    fn login(&self, user: &str, password: &str, now: Instant) -> Reply {
        let creds = {
            let mut inner = lock(&self.inner);
            inner
                .failures
                .retain(|t| now.saturating_duration_since(*t) < FAIL_WINDOW);
            if inner.failures.len() >= MAX_FAILURES {
                return err(429, "too many failed logins; try again in 10 minutes");
            }
            match &inner.creds {
                Some(c) => c.clone(),
                None => return err(409, "no login set up yet"),
            }
        };
        // Verify even for a wrong user, so both take the same time.
        let ok = verify(password, &creds.hash) && user == creds.user;
        let mut inner = lock(&self.inner);
        if !ok {
            inner.failures.push(now);
            drop(inner);
            log_warn!("web app: failed login");
            if self.file.is_some() {
                std::thread::sleep(Duration::from_secs(1));
            }
            return err(401, "wrong username or password");
        }
        let cookie = Self::new_session(&mut inner, now);
        let mut r = Reply::json(200, json!({"ack": true}).to_string());
        r.headers.push(("Set-Cookie", cookie));
        r
    }

    fn change_password(&self, old: &str, new: &str, keep: &str) -> Reply {
        let creds = match lock(&self.inner).creds.clone() {
            Some(c) => c,
            None => return err(409, "no login set up yet"),
        };
        if !verify(old, &creds.hash) {
            return err(401, "wrong password");
        }
        if let Err(e) = check_new(&creds.user, new) {
            return err(400, &e);
        }
        let creds = match hash(new) {
            Ok(h) => Credentials { hash: h, ..creds },
            Err(e) => return err(500, &e),
        };
        let mut inner = lock(&self.inner);
        if let Some(f) = &self.file {
            if let Err(e) = save(f, &creds) {
                return err(500, &e);
            }
        }
        inner.creds = Some(creds);
        // Other sessions end; this one stays.
        inner.sessions.retain(|k, _| k == keep);
        log_info!("web app: password changed");
        Reply::json(200, json!({"ack": true}).to_string())
    }
}

fn err(status: u16, reason: &str) -> Reply {
    Reply::json(status, json!({"ack": false, "reason": reason}).to_string())
}

/// Username and password rules.
fn check_new(user: &str, password: &str) -> Result<(), String> {
    if user.is_empty()
        || user.chars().count() > MAX_USER
        || user.trim() != user
        || user.chars().any(char::is_control)
    {
        return Err(format!(
            "username: 1–{MAX_USER} characters, no leading/trailing spaces"
        ));
    }
    let n = password.chars().count();
    if !(MIN_PASSWORD..=MAX_PASSWORD).contains(&n) {
        return Err(format!(
            "password: {MIN_PASSWORD}–{MAX_PASSWORD} characters"
        ));
    }
    Ok(())
}

fn argon2() -> Argon2<'static> {
    // Lighter parameters in tests (debug builds hash slowly); verification
    // reads the parameters from the stored hash either way.
    #[cfg(test)]
    {
        let p = argon2::Params::new(1024, 1, 1, None).expect("valid params");
        Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, p)
    }
    #[cfg(not(test))]
    Argon2::default()
}

fn hash(password: &str) -> Result<String, String> {
    let salt = SaltString::generate(&mut OsRng);
    argon2()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| format!("hashing failed: {e}"))
}

fn verify(password: &str, phc: &str) -> bool {
    PasswordHash::new(phc)
        .map(|h| {
            Argon2::default()
                .verify_password(password.as_bytes(), &h)
                .is_ok()
        })
        .unwrap_or(false)
}

/// Read the auth file: `Ok(None)` if it does not exist.
pub fn load(path: &Path) -> Result<Option<Credentials>, String> {
    match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s)
            .map(Some)
            .map_err(|e| format!("{} unreadable: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Write the auth file atomically, readable only by the service user.
pub fn save(path: &Path, creds: &Credentials) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("tmp");
    let fail = |e: std::io::Error| format!("cannot save {}: {e}", path.display());
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(fail)?;
    let body = serde_json::to_string_pretty(creds).expect("serializable");
    f.write_all(body.as_bytes()).map_err(fail)?;
    f.sync_all().map_err(fail)?;
    std::fs::rename(&tmp, path).map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(path: &str, body: &str, cookie: &str) -> Request {
        Request {
            method: "POST".into(),
            path: path.into(),
            content_type: "application/json".into(),
            body: body.into(),
            cookie: cookie.into(),
            ..Request::default()
        }
    }

    fn get(path: &str, cookie: &str) -> Request {
        Request {
            method: "GET".into(),
            path: path.into(),
            cookie: cookie.into(),
            ..Request::default()
        }
    }

    fn api(_: &Request) -> (u16, String) {
        (200, r#"{"secret":true}"#.into())
    }

    fn cookie_of(r: &Reply) -> String {
        let v = &r
            .headers
            .iter()
            .find(|(k, _)| *k == "Set-Cookie")
            .unwrap()
            .1;
        assert!(
            v.contains("HttpOnly") && v.contains("SameSite=Strict"),
            "{v}"
        );
        v.split(';').next().unwrap().to_string()
    }

    fn auth(web: &Web, cookie: &str) -> Value {
        let r = web.route(&get("/ductbridge/auth", cookie), Instant::now(), api);
        serde_json::from_str(&r.body).unwrap()
    }

    #[test]
    fn first_visit_sets_up_then_logs_in() {
        let web = Web::with_credentials(None);
        let now = Instant::now();
        assert_eq!(auth(&web, "")["auth"], "setup");
        // The page itself is always served; the API is not.
        let page = web.route(&get("/ductbridge/", ""), now, api);
        assert_eq!(page.status, 200);
        assert!(page.content_type.starts_with("text/html"));
        for p in [
            "/ductbridge/settings",
            "/ductbridge/setDampers",
            "/ductbridge/diagnostics",
        ] {
            assert_eq!(
                web.route(&get(p, "zone=1&min=0&max=100"), now, api).status,
                401,
                "{p}"
            );
        }
        // Weak input is refused.
        let r = web.route(
            &post(
                "/ductbridge/setup",
                r#"{"user":"me","password":"short"}"#,
                "",
            ),
            now,
            api,
        );
        assert_eq!(r.status, 400, "{}", r.body);
        let r = web.route(
            &post(
                "/ductbridge/setup",
                r#"{"user":" me","password":"long enough"}"#,
                "",
            ),
            now,
            api,
        );
        assert_eq!(r.status, 400);
        // Setup logs in.
        let r = web.route(
            &post(
                "/ductbridge/setup",
                r#"{"user":"me","password":"long enough"}"#,
                "",
            ),
            now,
            api,
        );
        assert_eq!(r.status, 200, "{}", r.body);
        let c = cookie_of(&r);
        assert_eq!(auth(&web, &c)["auth"], "ok");
        assert_eq!(auth(&web, &c)["user"], "me");
        assert_eq!(
            web.route(&get("/ductbridge/settings", &format!("x=1; {c}")), now, api)
                .status,
            200
        );
        // Only once.
        let r = web.route(
            &post(
                "/ductbridge/setup",
                r#"{"user":"you","password":"long enough"}"#,
                "",
            ),
            now,
            api,
        );
        assert_eq!(r.status, 409);
        // Log out, then in again.
        let r = web.route(&post("/ductbridge/logout", "{}", &c), now, api);
        assert!(r.headers.iter().any(|(_, v)| v.contains("Max-Age=0")));
        assert_eq!(auth(&web, &c)["auth"], "login");
        let r = web.route(
            &post(
                "/ductbridge/login",
                r#"{"user":"me","password":"wrong one"}"#,
                "",
            ),
            now,
            api,
        );
        assert_eq!(r.status, 401);
        let r = web.route(
            &post(
                "/ductbridge/login",
                r#"{"user":"you","password":"long enough"}"#,
                "",
            ),
            now,
            api,
        );
        assert_eq!(r.status, 401);
        let r = web.route(
            &post(
                "/ductbridge/login",
                r#"{"user":"me","password":"long enough"}"#,
                "",
            ),
            now,
            api,
        );
        assert_eq!(r.status, 200);
        let c2 = cookie_of(&r);
        assert_ne!(c, c2);
        assert_eq!(auth(&web, &c2)["auth"], "ok");
        // Sessions expire.
        let later = now + SESSION_TTL + Duration::from_secs(1);
        assert_eq!(
            web.route(&get("/ductbridge/settings", &c2), later, api)
                .status,
            401
        );
    }

    #[test]
    fn capabilities_need_no_login() {
        let web = Web::with_credentials(None);
        let now = Instant::now();
        assert_eq!(
            web.route(&get("/ductbridge/capabilities", ""), now, api)
                .status,
            200
        );
        assert_eq!(
            web.route(&get("/ductbridge/settings", ""), now, api).status,
            401
        );
    }

    #[test]
    fn posts_must_be_json_and_logins_are_rate_limited() {
        let web = Web::with_credentials(None);
        let now = Instant::now();
        let mut form = post("/ductbridge/setup", "user=me&password=long+enough", "");
        form.content_type = "application/x-www-form-urlencoded".into();
        assert_eq!(
            web.route(&form, now, api).status,
            415,
            "cross-site forms refused"
        );
        web.route(
            &post(
                "/ductbridge/setup",
                r#"{"user":"me","password":"long enough"}"#,
                "",
            ),
            now,
            api,
        );
        for _ in 0..MAX_FAILURES {
            let r = web.route(
                &post(
                    "/ductbridge/login",
                    r#"{"user":"me","password":"bad pass"}"#,
                    "",
                ),
                now,
                api,
            );
            assert_eq!(r.status, 401);
        }
        let good = post(
            "/ductbridge/login",
            r#"{"user":"me","password":"long enough"}"#,
            "",
        );
        assert_eq!(web.route(&good, now, api).status, 429);
        assert_eq!(web.route(&good, now + FAIL_WINDOW, api).status, 200);
        assert_eq!(
            web.route(&post("/ductbridge/settings", "{}", ""), now, api)
                .status,
            405
        );
    }

    #[test]
    fn password_change_keeps_this_session_only() {
        let web = Web::with_credentials(None);
        let now = Instant::now();
        let a = cookie_of(&web.route(
            &post(
                "/ductbridge/setup",
                r#"{"user":"me","password":"long enough"}"#,
                "",
            ),
            now,
            api,
        ));
        let b = cookie_of(&web.route(
            &post(
                "/ductbridge/login",
                r#"{"user":"me","password":"long enough"}"#,
                "",
            ),
            now,
            api,
        ));
        let ch = |old: &str, new: &str, c: &str| {
            let body = json!({"password": old, "newPassword": new}).to_string();
            web.route(&post("/ductbridge/password", &body, c), now, api)
                .status
        };
        assert_eq!(ch("long enough", "even longer", ""), 401, "needs a session");
        assert_eq!(ch("wrong pass", "even longer", &a), 401);
        assert_eq!(ch("long enough", "short", &a), 400);
        assert_eq!(ch("long enough", "even longer", &a), 200);
        assert_eq!(auth(&web, &a)["auth"], "ok");
        assert_eq!(auth(&web, &b)["auth"], "login");
        let r = web.route(
            &post(
                "/ductbridge/login",
                r#"{"user":"me","password":"even longer"}"#,
                "",
            ),
            now,
            api,
        );
        assert_eq!(r.status, 200);
    }

    #[test]
    fn off_means_no_login() {
        let web = Web::off();
        let now = Instant::now();
        assert_eq!(auth(&web, "")["auth"], "off");
        assert_eq!(
            web.route(&get("/ductbridge/settings", ""), now, api).status,
            200
        );
        let r = web.route(
            &post(
                "/ductbridge/setup",
                r#"{"user":"me","password":"long enough"}"#,
                "",
            ),
            now,
            api,
        );
        assert_eq!(r.status, 400);
        assert_eq!(web.route(&get("/ductbridge", ""), now, api).status, 302);
    }

    #[test]
    fn auth_file_round_trip_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ductbridge-web-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("web_auth.json");
        let _ = std::fs::remove_file(&f);
        assert_eq!(load(&f).unwrap(), None);
        let web = Web::new(Some(f.clone()));
        let now = Instant::now();
        let r = web.route(
            &post(
                "/ductbridge/setup",
                r#"{"user":"me","password":"long enough"}"#,
                "",
            ),
            now,
            api,
        );
        assert_eq!(r.status, 200, "{}", r.body);
        let mode = std::fs::metadata(&f).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let c = load(&f).unwrap().unwrap();
        assert_eq!(c.user, "me");
        assert!(c.hash.starts_with("$argon2id$") && !c.hash.contains("long enough"));
        // A restart keeps the login.
        let web = Web::new(Some(f.clone()));
        assert_eq!(auth(&web, "")["auth"], "login");
        // An unreadable file blocks setup instead of allowing a new claim.
        std::fs::write(&f, "garbage").unwrap();
        let web = Web::new(Some(f.clone()));
        assert_eq!(auth(&web, "")["auth"], "broken");
        let r = web.route(
            &post(
                "/ductbridge/setup",
                r#"{"user":"x","password":"long enough"}"#,
                "",
            ),
            now,
            api,
        );
        assert_eq!(r.status, 409);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
