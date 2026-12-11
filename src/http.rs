//! Minimal HTTP/1.1 server for the port-2025 API (std only).
//!
//! GET requests for the tablet API, plus small JSON POST bodies for the web
//! app's login (`/ductbridge/…`, see [`crate::web`]); one request per
//! connection (`Connection: close`).
//! The request line is parsed leniently because clients put raw, unescaped
//! JSON — spaces included — in the query string.
//!
//! [`parse_request`] and [`route`] are pure; [`serve`] does the socket I/O.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::api::{self, ApiInfo};
use crate::bridge::Handle;
use crate::guard::Guard;
use crate::{log_debug, log_info, log_warn};

/// Largest request head accepted.
pub const MAX_REQUEST: usize = 16 * 1024;
/// Largest request body accepted (the web app's login forms).
pub const MAX_BODY: usize = 8 * 1024;
/// Concurrent connections served; more are refused with 503.
pub const MAX_CONNECTIONS: usize = 16;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// How long `getSystemData` waits for the bus data before answering 503.
/// Below the 4 s timeout of the common Python client.
pub const READY_WAIT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub path: String,
    /// Raw query string, not decoded.
    pub query: String,
    /// `Cookie` header, raw ("" if none).
    pub cookie: String,
    /// `Content-Type` header ("" if none).
    pub content_type: String,
    /// `Host` header ("" if none).
    pub host: String,
    /// `Sec-Fetch-Site` header ("" if none; browsers only).
    pub sec_fetch_site: String,
    /// `Origin` header ("" if none); only logged, at debug.
    pub origin: String,
    /// Body (`Content-Length` bytes; never logged).
    pub body: String,
}

/// A reply: status, content type, body and extra headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
    pub headers: Vec<(&'static str, String)>,
}

impl Reply {
    pub fn json(status: u16, body: impl Into<String>) -> Reply {
        Reply {
            status,
            content_type: "application/json",
            body: body.into(),
            headers: Vec::new(),
        }
    }
}

/// Parse a request head. `Ok(None)` means more bytes are needed; `Err`
/// carries the HTTP status to answer with.
pub fn parse_request(buf: &[u8]) -> Result<Option<Request>, (u16, String)> {
    let too_large = || Err((413, "request too large".to_string()));
    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        if buf.len() > MAX_REQUEST {
            return too_large();
        }
        return Ok(None);
    };
    // Checked on the complete head too, so the limit does not depend on how
    // the bytes were split across reads.
    if end + 4 > MAX_REQUEST {
        return too_large();
    }
    let head = String::from_utf8_lossy(&buf[..end]);
    let line = head.lines().next().unwrap_or("");
    let (method, rest) = line
        .split_once(' ')
        .ok_or((400, "bad request line".to_string()))?;
    // The target runs to the last " HTTP/": raw JSON may contain spaces.
    let target = match rest.rfind(" HTTP/") {
        Some(i) => &rest[..i],
        None => rest,
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let header = |name: &str| {
        head.lines()
            .skip(1)
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim().to_string())
    };
    let len = match header("Content-Length") {
        None => 0,
        Some(v) => v
            .parse::<usize>()
            .map_err(|_| (400, "bad Content-Length".to_string()))?,
    };
    if len > MAX_BODY {
        return too_large();
    }
    let start = end + 4;
    if buf.len() < start + len {
        return Ok(None);
    }
    Ok(Some(Request {
        method: method.to_string(),
        path: path.to_string(),
        query: query.to_string(),
        cookie: header("Cookie").unwrap_or_default(),
        content_type: header("Content-Type").unwrap_or_default(),
        host: header("Host").unwrap_or_default(),
        sec_fetch_site: header("Sec-Fetch-Site").unwrap_or_default(),
        origin: header("Origin").unwrap_or_default(),
        body: String::from_utf8_lossy(&buf[start..start + len]).into_owned(),
    }))
}

/// Handle one request: returns (status, JSON body). `getSystemData` waits
/// Query parameters phone apps send that identify a person or device (push
/// token, app user id, device name): masked in the debug log.
const PRIVATE_PARAMS: [&str; 3] = ["fcmToken", "uid", "deviceName"];

/// The query string with [`PRIVATE_PARAMS`] values replaced by `***`.
pub fn redact(query: &str) -> String {
    query
        .split('&')
        .map(|kv| match kv.split_once('=') {
            Some((k, _)) if PRIVATE_PARAMS.contains(&k) => format!("{k}=***"),
            _ => kv.to_string(),
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// up to `ready_wait` for the bus data (e.g. just after startup).
pub fn route(
    req: &Request,
    handle: &Handle,
    info: &ApiInfo,
    ready_wait: Duration,
) -> (u16, String) {
    if req.method != "GET" {
        return (405, json!({"error": "only GET is supported"}).to_string());
    }
    match req.path.as_str() {
        "/getSystemData" => {
            let deadline = Instant::now() + ready_wait;
            loop {
                match api::system_data(&handle.snapshot(), info, Instant::now()) {
                    Ok(v) => return (200, v.to_string()),
                    Err(_) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(100))
                    }
                    Err(e) => return (503, json!({"error": e}).to_string()),
                }
            }
        }
        p @ ("/setAircon"
        | "/setMySystem"
        | "/setScene"
        | "/runScene"
        | "/setLightScene"
        | "/runLightScene"
        | "/setMonitor"
        | "/ductbridge/resetScene") => {
            let name = p.rsplit('/').next().unwrap_or(p);
            let now = Instant::now();
            let result = handle
                .submit(now, |st| {
                    let plan = match name {
                        "setAircon" => api::set_aircon(&req.query, st, now)?,
                        "setScene" | "setLightScene" => {
                            crate::scenes::set_scene(&req.query, st, now)?
                        }
                        "runScene" | "runLightScene" => {
                            crate::scenes::run_scene(&req.query, st, now)?
                        }
                        "resetScene" => crate::scenes::reset_scene(&req.query, st)?,
                        "setMonitor" => crate::monitors::set_monitor(&req.query, st)?,
                        _ => api::set_my_system(&req.query, st)?,
                    };
                    for w in &plan.writes {
                        log_info!("API write: {}", crate::describe(w));
                    }
                    Ok(plan)
                })
                .map_err(|e| e.to_string());
            if let Err(e) = &result {
                log_warn!("{name} refused: {e}");
            }
            (200, api::ack(name, &result).to_string())
        }
        "/ductbridge/settings" => (200, crate::settings::get(&handle.app().1).to_string()),
        "/ductbridge/setSettings" => {
            let r = handle.update_app(|app| crate::settings::set(&req.query, app));
            if let Err(e) = &r {
                log_warn!("setSettings refused: {e}");
            }
            let mut body = api::ack("setSettings", &r);
            body["settings"] = crate::settings::get(&handle.app().1);
            (200, body.to_string())
        }
        "/ductbridge/pairing" => (200, handle.pairing_status(Instant::now()).to_string()),
        p @ ("/ductbridge/pairStart" | "/ductbridge/pairConfirm" | "/ductbridge/pairCancel") => {
            let now = Instant::now();
            let r = match p {
                "/ductbridge/pairStart" => api::query_param(&req.query, "zone")
                    .and_then(|z| z.parse::<u8>().ok())
                    .filter(|z| (1..=crate::registers::MAX_ZONES).contains(z))
                    .ok_or_else(|| "zone must be 1-10".to_string())
                    .and_then(|z| handle.pairing_start(z, now)),
                "/ductbridge/pairConfirm" => handle.pairing_confirm(now),
                _ => {
                    handle.pairing_cancel();
                    Ok(())
                }
            };
            let name = &p["/ductbridge/".len()..];
            if let Err(e) = &r {
                log_warn!("{name} refused: {e}");
            }
            let mut body = api::ack(name, &r);
            body["pairing"] = handle.pairing_status(now);
            (200, body.to_string())
        }
        "/ductbridge/diagnostics" => (200, handle.diagnostics(Instant::now()).to_string()),
        "/ductbridge/setDampers" => {
            // Out of u8 range → 255, which every check refuses with its
            // own range message.
            let num = |k: &str| {
                api::query_param(&req.query, k)
                    .and_then(|v| v.trim().parse::<i64>().ok())
                    .map(|n| u8::try_from(n).unwrap_or(u8::MAX))
            };
            let r = match (num("zone"), num("min"), num("max")) {
                (Some(z), Some(min), Some(max)) => handle.set_dampers(z, min, max, Instant::now()),
                _ => Err("zone, min and max are required (numbers)".into()),
            };
            if let Err(e) = &r {
                log_warn!("setDampers refused: {e}");
            }
            let mut body = api::ack("setDampers", &r);
            if let Some(z) = num("zone").filter(|z| (1..=crate::registers::MAX_ZONES).contains(z)) {
                body["zone"] = crate::dampers::zone_json(&handle.snapshot(), z);
            }
            (200, body.to_string())
        }
        "/ductbridge/capabilities" => (200, api::capabilities(&handle.snapshot()).to_string()),
        "/ductbridge/status" => {
            let st = handle.snapshot();
            let body = json!({
                "version": env!("CARGO_PKG_VERSION"),
                "mode": format!("{:?}", st.mode),
                "phase": st.phase.map(|p| format!("{p:?}")),
                "transport": if st.legacy { "legacy-xml" } else { "register" },
                "unit": st.unit.map(|(t, u)| format!("{t:02x}:{u:05x}")),
                "pings": st.stats.pings,
            });
            (200, body.to_string())
        }
        p if unsupported_reason(p).is_some() => {
            let name = &p[1..];
            let reason = unsupported_reason(p).unwrap_or_default();
            // Logged at info so install day shows which app requests are not supported.
            log_info!("http: unsupported request {p}: answered ack false");
            (200, api::ack(name, &Err(reason)).to_string())
        }
        _ => (404, json!({"error": "not found"}).to_string()),
    }
}

/// Tablet endpoints ductbridge knows of but does not support. Apps get
/// `{"ack":false,"reason":…}` they can show, not a 404.
fn unsupported_reason(path: &str) -> Option<String> {
    let name = path.strip_prefix('/')?;
    Some(match name {
        "setZoneSensor" => "pairing a sensor from the phone app is not supported: use the \
             Sensors tab of ductbridge's web app (newer control boxes only)"
            .into(),
        "setLights" | "setThings" | "setSnapShot" | "setClock" | "setZoneTimer"
        | "setSystemData" => format!("{name} is not supported"),
        _ => return None,
    })
}

pub fn response(status: u16, body: &str) -> Vec<u8> {
    reply_bytes(&Reply::json(status, body))
}

pub fn reply_bytes(r: &Reply) -> Vec<u8> {
    let reason = match r.status {
        200 => "OK",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        421 => "Misdirected Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "Service Unavailable",
    };
    let mut head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\n",
        r.status,
        r.content_type,
        r.body.len()
    );
    for (k, v) in &r.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("Connection: close\r\n\r\n");
    let mut out = head.into_bytes();
    out.extend_from_slice(r.body.as_bytes());
    out
}

/// The browser headers a request carried, for the debug log (issue 44: to
/// see whether a client app sends `Origin`, before refusing by it).
fn browser_headers(req: &Request) -> String {
    let mut out = String::new();
    for (name, v) in [
        ("Origin", &req.origin),
        ("Sec-Fetch-Site", &req.sec_fetch_site),
    ] {
        if !v.is_empty() {
            let v: String = v.chars().take(80).filter(|c| !c.is_control()).collect();
            out.push_str(&format!(" [{name}: {v}]"));
        }
    }
    out
}

/// Refusals by [`Guard`] are logged at warn at most this often; the others
/// in between are counted.
const REFUSAL_LOG_EVERY: Duration = Duration::from_secs(60);

/// The request guard (issue 44) and its rate-limited refusal log.
pub struct Shield {
    guard: Guard,
    log: Mutex<(Option<Instant>, u64)>,
}

impl Shield {
    pub fn new(guard: Guard) -> Self {
        Shield {
            guard,
            log: Mutex::new((None, 0)),
        }
    }

    /// `Some(reply)` if the request is refused.
    fn refuse(&self, req: &Request, now: Instant) -> Option<Reply> {
        let (status, why) = self.guard.check(&req.host, &req.sec_fetch_site).err()?;
        let mut log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        let (last, skipped) = &mut *log;
        if last.is_none_or(|t| now.saturating_duration_since(t) >= REFUSAL_LOG_EVERY) {
            let more = if *skipped > 0 {
                format!(" ({skipped} more refused since the last message)")
            } else {
                String::new()
            };
            log_warn!(
                "http: refused {} {} from a browser on another site or under another host name ({why}){more}; \
                 a host name of your own goes in allowed_hosts",
                req.method,
                req.path
            );
            *last = Some(now);
            *skipped = 0;
        } else {
            *skipped += 1;
        }
        Some(Reply::json(
            status,
            json!({"error": format!("refused: {why} (see allowed_hosts in the ductbridge config)")})
                .to_string(),
        ))
    }
}

fn handle_conn(
    mut s: TcpStream,
    handle: &Handle,
    info: &ApiInfo,
    web: &crate::web::Web,
    shield: &Shield,
    ready_wait: Duration,
) {
    // One deadline for the whole request head, so a client trickling bytes
    // cannot hold a connection slot indefinitely.
    let deadline = Instant::now() + IO_TIMEOUT;
    let _ = s.set_write_timeout(Some(IO_TIMEOUT));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    let reply = loop {
        match parse_request(&buf) {
            Ok(Some(req)) => {
                log_debug!(
                    "http {} {}?{}{}",
                    req.method,
                    req.path,
                    redact(&req.query),
                    browser_headers(&req)
                );
                let api = |r: &Request| route(r, handle, info, ready_wait);
                if let Some(refused) = shield.refuse(&req, Instant::now()) {
                    break refused;
                }
                let reply = if crate::web::is_web(&req.path) {
                    web.route(&req, Instant::now(), api)
                } else {
                    let (status, body) = api(&req);
                    Reply::json(status, body)
                };
                // Logged at info so install day shows which app requests are not supported.
                if matches!(reply.status, 404 | 405) {
                    log_info!("http: unsupported request {:?} {:?}", req.method, req.path);
                }
                break reply;
            }
            Ok(None) => {}
            Err((status, e)) => break Reply::json(status, json!({"error": e}).to_string()),
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || s.set_read_timeout(Some(left)).is_err() {
            log_debug!("http: request head not received in time");
            return;
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let _ = s.write_all(&reply_bytes(&reply));
}

/// Accept connections forever, one thread per connection.
pub fn serve(
    listener: TcpListener,
    handle: Handle,
    info: ApiInfo,
    web: crate::web::Web,
    guard: Guard,
) {
    serve_with(listener, handle, info, web, guard, READY_WAIT)
}

/// [`serve`] with a custom readiness wait (tests).
pub fn serve_with(
    listener: TcpListener,
    handle: Handle,
    info: ApiInfo,
    web: crate::web::Web,
    guard: Guard,
    ready_wait: Duration,
) {
    let info = Arc::new(info);
    let web = Arc::new(web);
    let shield = Arc::new(Shield::new(guard));
    let active = Arc::new(AtomicUsize::new(0));
    for conn in listener.incoming() {
        let mut s = match conn {
            Ok(s) => s,
            Err(e) => {
                log_warn!("http accept: {e}");
                continue;
            }
        };
        if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            active.fetch_sub(1, Ordering::SeqCst);
            // On the accept thread: never let a slow client block it.
            let _ = s.set_write_timeout(Some(Duration::from_millis(500)));
            let _ = s.write_all(&response(503, r#"{"error":"busy"}"#));
            continue;
        }
        let (handle, info, web, shield, active) = (
            handle.clone(),
            info.clone(),
            web.clone(),
            shield.clone(),
            active.clone(),
        );
        std::thread::spawn(move || {
            handle_conn(s, &handle, &info, &web, &shield, ready_wait);
            active.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{Bridge, TxMode};
    use crate::frame::encode;
    use std::net::TcpListener;

    #[test]
    fn parses_raw_unescaped_json_target() {
        let r = parse_request(
            b"GET /setAircon?json={\"aircons\": { \"ac1\": { \"info\" : { \"state\": \"on\" } } } } HTTP/1.1\r\nHost: x\r\n\r\n",
        )
        .unwrap()
        .unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(r.path, "/setAircon");
        assert_eq!(
            r.query,
            "json={\"aircons\": { \"ac1\": { \"info\" : { \"state\": \"on\" } } } }"
        );
        assert_eq!(
            parse_request(b"GET /getSystemData HTTP/1.1\r\n").unwrap(),
            None
        );
        assert_eq!(
            parse_request(&vec![b'a'; MAX_REQUEST + 1]).unwrap_err().0,
            413
        );
        // A complete but oversized head is refused too.
        let mut big = b"GET /x?".to_vec();
        big.resize(MAX_REQUEST, b'a');
        big.extend_from_slice(b" HTTP/1.1\r\n\r\n");
        assert_eq!(parse_request(&big).unwrap_err().0, 413);
        assert_eq!(parse_request(b"nonsense\r\n\r\n").unwrap_err().0, 400);
    }

    fn get(addr: std::net::SocketAddr, target: &str) -> (u16, serde_json::Value) {
        get_with(addr, target, "Host: t\r\n")
    }

    fn get_with(
        addr: std::net::SocketAddr,
        target: &str,
        headers: &str,
    ) -> (u16, serde_json::Value) {
        let mut s = TcpStream::connect(addr).unwrap();
        write!(s, "GET {target} HTTP/1.1\r\n{headers}\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let (head, body) = out.split_once("\r\n\r\n").unwrap();
        let status = head[9..12].parse().unwrap();
        (status, serde_json::from_str(body).unwrap())
    }

    /// Drive an active bridge to Steady with two zones, then serve on a
    /// loopback port and talk to it over real TCP.
    #[test]
    fn browser_headers_are_shown_in_the_debug_log() {
        let mut req = Request::default();
        assert_eq!(browser_headers(&req), "");
        req.origin = "null".into();
        req.sec_fetch_site = "cross-site\u{7}".into();
        assert_eq!(
            browser_headers(&req),
            " [Origin: null] [Sec-Fetch-Site: cross-site]"
        );
        let r = parse_request(b"GET / HTTP/1.1\r\nOrigin: http://a.example\r\n\r\n")
            .unwrap()
            .unwrap();
        assert_eq!(r.origin, "http://a.example");
    }

    #[test]
    fn private_query_values_are_masked_in_logs() {
        let q = "uid=abc123&fcmToken=tok:en-1&notificationVersion=V3&deviceName=Pixel%2010";
        assert_eq!(
            redact(q),
            "uid=***&fcmToken=***&notificationVersion=V3&deviceName=***"
        );
        assert_eq!(redact(r#"json={"id":"s1"}"#), r#"json={"id":"s1"}"#);
        assert_eq!(redact(""), "");
    }

    #[test]
    fn end_to_end_over_tcp() {
        let t = Instant::now();
        let (mut b, h) = Bridge::new(TxMode::Active, t);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let info = ApiInfo::default();
        std::thread::spawn({
            let h = h.clone();
            move || {
                serve_with(
                    listener,
                    h,
                    info,
                    crate::web::Web::off(),
                    Guard::default(),
                    Duration::from_millis(200),
                )
            }
        });

        // Before the bus has delivered anything: 503 so clients retry.
        assert_eq!(get(addr, "/getSystemData").0, 503);

        for f in [
            "Ping",
            "CAN2 in use",
            "Ping",
            "getCAN 1 0703abcde0602030300000000",
            "Ping",
            "Ping",
            "getCAN 1 0703abcde0120010000000000 0703abcde0501010330000100 0703abcde0301e40030000000 0703abcde0401006400000000",
            "Ping",
        ] {
            b.on_bytes(&encode(f), t);
        }
        let (status, d) = get(addr, "/getSystemData");
        assert_eq!(status, 200);
        // The body is exactly one JSON object: '{' first, '}' last.
        let req = Request {
            method: "GET".into(),
            path: "/getSystemData".into(),
            query: String::new(),
            ..Request::default()
        };
        let (_, body) = route(&req, &h, &ApiInfo::default(), Duration::ZERO);
        assert!(body.starts_with('{') && body.ends_with('}'), "{body}");
        assert_eq!(d["aircons"]["ac1"]["info"]["state"], "on");
        assert_eq!(d["aircons"]["ac1"]["zones"]["z01"]["value"], 100);

        // Raw unescaped JSON, as phone apps send it.
        let (status, d) = get(
            addr,
            r#"/setAircon?json={"aircons": { "ac1": { "info" : { "state": "off" } } } }"#,
        );
        assert_eq!((status, &d["ack"]), (200, &json!(true)));
        let (_, d) = get(addr, r#"/setAircon?json={"ac1":{"info":{"setTemp":40}}}"#);
        assert_eq!(d["ack"], false);

        // Issue 44: a web page's cross-site request or a rebinding host
        // name is refused before it reaches the API; nothing is written.
        let on = r#"/setAircon?json={"ac1":{"info":{"state":"on"}}}"#;
        let pending = h.snapshot().pending.len();
        for (headers, want) in [
            ("Host: 10.1.2.3:2025\r\nSec-Fetch-Site: cross-site\r\n", 403),
            ("Host: rebind.example.com:2025\r\n", 421),
        ] {
            let (status, d) = get_with(addr, on, headers);
            assert_eq!(status, want, "{headers}");
            assert!(d["error"].as_str().unwrap().starts_with("refused"));
        }
        assert_eq!(h.snapshot().pending.len(), pending);
        // The Pi's address, same-origin (the web app) and no Host at all work.
        for headers in ["Host: 10.1.2.3:2025\r\nSec-Fetch-Site: same-origin\r\n", ""] {
            assert_eq!(
                get_with(addr, "/getSystemData", headers).0,
                200,
                "{headers}"
            );
        }
        assert!(d["reason"].as_str().unwrap().contains("outside"));

        // A second partial update before the box confirms the first keeps
        // the first one's change (off) instead of reverting it.
        let (_, d) = get(addr, r#"/setAircon?json={"ac1":{"info":{"mode":"heat"}}}"#);
        assert_eq!(d["ack"], true);

        // The merged write goes out on the next free slot.
        let out = b.on_bytes(&encode("Ping"), t).unwrap();
        assert_eq!(out, encode("setCAN 0701abcde0500020330000100"));

        assert_eq!(get(addr, "/setLights?json={}").1["ack"], false);
        // Known tablet endpoints that are not supported: ack false, not 404.
        for p in [
            "/setZoneSensor?json={}",
            "/setSnapShot",
            "/setClock",
            "/setZoneTimer",
        ] {
            let (status, d) = get(addr, p);
            assert_eq!((status, &d["ack"]), (200, &json!(false)), "{p}");
            assert!(d["reason"].as_str().is_some_and(|r| !r.is_empty()), "{p}");
        }
        let (_, d) = get(addr, "/setZoneSensor?json={}");
        assert!(d["reason"].as_str().unwrap().contains("Sensors tab"));
        assert_eq!(get(addr, "/setNothing").0, 404);
        // Scenes: added from an app, listed in getSystemData.
        let (_, d) = get(
            addr,
            r#"/setScene?json={"id":"s10001","name":"Morning","startTime":390}"#,
        );
        assert_eq!(d["ack"], true, "{d}");
        let (_, d) = get(addr, "/getSystemData");
        assert_eq!(d["myScenes"]["scenes"]["s10001"]["name"], "Morning");
        assert_eq!(d["myScenes"]["scenesOrder"], json!(["s10001"]));
        // Events: added from an app, listed in getSystemData.
        let (_, d) = get(
            addr,
            r#"/setMonitor?json={"id":"m1","name":"Hot","events":{"zoneTempEnabled":true,"zoneTempThresholdValue":26}}"#,
        );
        assert_eq!(d["ack"], true, "{d}");
        assert_eq!(d["request"], "setMonitor");
        let (_, d) = get(addr, "/getSystemData");
        assert_eq!(d["myMonitors"]["monitors"]["m1"]["name"], "Hot");
        assert_eq!(d["myMonitors"]["monitorsOrder"], json!(["m1"]));
        let (_, d) = get(addr, r#"/setMonitor?json={"id":"m1","startTime":9999}"#);
        assert_eq!(d["ack"], false, "{d}");
        // The official app's endpoints: setLightScene / runLightScene.
        let (_, d) = get(
            addr,
            r#"/setLightScene?json={"id":"s10002","name":"Evening","aircons":{"ac1":{"info":{"state":"off"}}}}"#,
        );
        assert_eq!(d["ack"], true, "{d}");
        let (_, d) = get(
            addr,
            r#"/runLightScene?json={"id":"s10002","name":"Evening"}"#,
        );
        assert_eq!(d["ack"], true, "{d}");
        let (_, d) = get(
            addr,
            r#"/runLightScene?json={"id":"s1","name":"MyWelcome"}"#,
        );
        assert_eq!(d["ack"], true, "unstored built-in: no-op, {d}");
        // Reset a built-in to its default.
        let (_, d) = get(
            addr,
            r#"/setLightScene?json={"id":"s2","aircons":{"ac1":{"info":{"state":"off"}}}}"#,
        );
        assert_eq!(d["ack"], true, "{d}");
        let (_, d) = get(addr, "/ductbridge/resetScene?id=s2");
        assert_eq!(d["ack"], true, "{d}");
        assert_eq!(d["request"], "resetScene");
        let (_, d) = get(addr, "/getSystemData");
        assert_eq!(d["myScenes"]["scenes"]["s2"]["aircons"], json!({}));
        let (_, d) = get(addr, r#"/runScene?json="s10001""#);
        assert_eq!(d["ack"], false);
        assert_eq!(get(addr, "/nope").0, 404);
        let (status, c) = get(addr, "/ductbridge/capabilities");
        assert_eq!((status, &c["autoFan"]), (200, &json!(true)));
        let (status, s) = get(addr, "/ductbridge/status");
        assert_eq!(status, 200);
        assert_eq!(s["transport"], "register");
        assert_eq!(s["version"], env!("CARGO_PKG_VERSION"));
        // ductbridge's own settings.
        let (_, d) = get(addr, "/ductbridge/settings");
        assert_eq!(d["mySleepSaver"]["start"], "22:00", "{d}");
        let (_, d) = get(
            addr,
            r#"/ductbridge/setSettings?json={"mySleepSaver":{"end":"07:15"}}"#,
        );
        assert_eq!(d["ack"], true, "{d}");
        assert_eq!(d["settings"]["mySleepSaver"]["end"], "07:15");
        let (_, d) = get(
            addr,
            r#"/ductbridge/setSettings?json={"mySleepSaver":{"end":"7pm"}}"#,
        );
        assert_eq!(d["ack"], false, "{d}");
        assert_eq!(d["settings"]["mySleepSaver"]["end"], "07:15", "unchanged");
        // Sensor pairing (web app).
        let (_, d) = get(addr, "/ductbridge/pairing");
        assert_eq!(
            (d["state"].as_str(), d["available"].as_bool()),
            (Some("idle"), Some(true)),
            "{d}"
        );
        let (_, d) = get(addr, "/ductbridge/pairStart?zone=11");
        assert_eq!(d["ack"], false, "{d}");
        let (_, d) = get(addr, "/ductbridge/pairStart?zone=1");
        assert_eq!(d["ack"], true, "{d}");
        assert_eq!(d["pairing"]["state"], "waiting");
        let (_, d) = get(addr, "/ductbridge/pairConfirm");
        assert_eq!(d["ack"], false, "nothing found yet: {d}");
        let (_, d) = get(addr, "/ductbridge/pairCancel");
        assert_eq!(d["pairing"]["state"], "idle", "{d}");
        // Damper limits: logged-in endpoint only, checked, no optimistic
        // update; the open API still refuses them.
        let (_, d) = get(
            addr,
            r#"/setAircon?json={"ac1":{"zones":{"z01":{"maxDamper":90}}}}"#,
        );
        assert_eq!(d["ack"], false, "{d}");
        // Out-of-range numbers get the range message, not "numbers".
        for q in ["zone=1&min=0&max=300", "zone=1&min=-5&max=100"] {
            let (_, d) = get(addr, &format!("/ductbridge/setDampers?{q}"));
            assert!(
                d["reason"].as_str().unwrap().contains("steps of 5"),
                "{q}: {d}"
            );
        }
        for q in [
            "zone=2&min=0&max=100",
            "zone=1&min=10",
            "zone=1&min=10&max=92",
        ] {
            let (_, d) = get(addr, &format!("/ductbridge/setDampers?{q}"));
            assert_eq!(d["ack"], false, "{q}: {d}");
        }
        let (_, d) = get(addr, "/ductbridge/setDampers?zone=1&min=10&max=90");
        assert_eq!(d["ack"], true, "{d}");
        assert_eq!(
            d["zone"],
            json!({"zone": 1, "minDamper": 0, "maxDamper": 100})
        );
        let mut sent = String::new();
        for _ in 0..10 {
            let out = b.on_bytes(&encode("Ping"), t).unwrap_or_default();
            sent.push_str(&String::from_utf8_lossy(&out));
            if sent.contains("0701abcde04010a5a00000000") {
                break;
            }
            if out.starts_with(b"<U>setCAN") {
                b.on_bytes(&encode("getCAN 1 "), t);
            }
        }
        assert!(sent.contains("0701abcde04010a5a00000000"), "{sent}");
        // Sensor diagnostics.
        let (status, d) = get(addr, "/ductbridge/diagnostics");
        assert_eq!(status, 200);
        assert_eq!(d["zones"]["1"]["sensor"], false, "{d}");
        assert_eq!(d["missingAfterHours"], 6.0);
    }

    #[test]
    fn slow_request_head_is_cut_off() {
        let (_b, h) = Bridge::new(TxMode::ListenOnly, Instant::now());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (server, _) = std::thread::scope(|sc| {
            let srv = sc.spawn(move || {
                let (s, _) = listener.accept().unwrap();
                let start = Instant::now();
                handle_conn(
                    s,
                    &h,
                    &ApiInfo::default(),
                    &crate::web::Web::off(),
                    &Shield::new(Guard::default()),
                    Duration::ZERO,
                );
                start.elapsed()
            });
            let mut c = TcpStream::connect(addr).unwrap();
            // Trickle a byte every second; never finish the head.
            for _ in 0..7 {
                if c.write_all(b"G").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            (srv.join().unwrap(), ())
        });
        assert!(server < IO_TIMEOUT + Duration::from_secs(1), "{server:?}");
    }

    #[test]
    fn get_system_data_waits_for_the_bus() {
        let t = Instant::now();
        let (mut b, h) = Bridge::new(TxMode::ListenOnly, t);
        let req = Request {
            method: "GET".into(),
            path: "/getSystemData".into(),
            query: String::new(),
            ..Request::default()
        };
        let waiter = std::thread::spawn({
            let h = h.clone();
            move || route(&req, &h, &ApiInfo::default(), Duration::from_secs(5)).0
        });
        std::thread::sleep(Duration::from_millis(150));
        b.on_bytes(
            &encode("getCAN 1 0703abcde0120010000000000 0703abcde0501010330000100 0703abcde0301e40030000000 0703abcde0401006400000000"),
            t,
        );
        assert_eq!(waiter.join().unwrap(), 200);
    }

    #[test]
    fn listen_only_refuses_writes() {
        let (mut b, h) = Bridge::new(TxMode::ListenOnly, Instant::now());
        b.on_bytes(
            &encode("getCAN 1 0703abcde0120010000000000 0703abcde0501010330000100 0703abcde0301e40030000000 0703abcde0401006400000000"),
            Instant::now(),
        );
        let req = Request {
            method: "GET".into(),
            path: "/setAircon".into(),
            query: r#"json={"ac1":{"info":{"state":"off"}}}"#.into(),
            ..Request::default()
        };
        let (status, body) = route(&req, &h, &ApiInfo::default(), Duration::ZERO);
        assert_eq!(status, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["ack"], false);
        assert!(v["reason"].as_str().unwrap().contains("listen-only"));
        // Reads still work.
        let req = Request {
            path: "/getSystemData".into(),
            query: String::new(),
            ..req
        };
        assert_eq!(route(&req, &h, &ApiInfo::default(), Duration::ZERO).0, 200);
        let req = Request {
            method: "POST".into(),
            ..req
        };
        assert_eq!(route(&req, &h, &ApiInfo::default(), Duration::ZERO).0, 405);
    }
}
