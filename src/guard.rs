//! Refuses requests a web page in a browser on the home network could make
//! (issue 44). The tablet API has no login, as the phone apps and Home
//! Assistant need, so any page a browser loads could otherwise send it
//! `setAircon` and friends.
//!
//! - Cross-site requests: `Sec-Fetch-Site` `cross-site` and `same-site` are
//!   refused. Browsers send it only to potentially trustworthy URLs (HTTPS,
//!   localhost; Fetch Metadata spec), so this covers the Cloudflare tunnel
//!   and localhost but not plain `http://<pi>:2025`: there a page can still
//!   trigger a GET (e.g. an `<img>`), and no header tells it apart from an
//!   app's request. Apps, Home Assistant and curl do not send it, and a
//!   request without it is allowed.
//! - DNS rebinding: a page points its own domain at the Pi, then reads the
//!   replies too. The `Host` header then carries that public domain, so only
//!   hosts that cannot be someone else's public domain are allowed: any IP
//!   address (any subnet, e.g. 10.0.0.0/8, and IPv6), `localhost`, names
//!   without a dot (`raspberrypi`), local suffixes (`.local`, `.lan`,
//!   `.home`, `.home.arpa`, `.internal`, `.localdomain`, `.localhost`), and the names
//!   in config `allowed_hosts` (e.g. a Cloudflare tunnel's host name). A
//!   request without `Host` (HTTP/1.0) is allowed.
//!
//! Pure: [`Guard::check`] decides, the caller logs and answers 403.

use std::net::{Ipv4Addr, Ipv6Addr};

/// Host name suffixes that are local by definition or convention, never a
/// public domain someone else controls.
const LOCAL_SUFFIXES: [&str; 7] = [
    ".local",
    ".lan",
    ".home",
    ".home.arpa",
    ".internal",
    ".localdomain",
    ".localhost",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guard {
    /// Refuse `Sec-Fetch-Site: cross-site` / `same-site` (config
    /// `block_cross_site`).
    pub cross_site: bool,
    /// Refuse `Host` headers that could be a rebinding domain (config
    /// `host_check`).
    pub host: bool,
    /// Extra host names to accept (config `allowed_hosts`), lowercase.
    pub allowed_hosts: Vec<String>,
}

impl Default for Guard {
    fn default() -> Self {
        Guard {
            cross_site: true,
            host: true,
            allowed_hosts: Vec::new(),
        }
    }
}

impl Guard {
    /// Both checks off (tests).
    pub fn off() -> Self {
        Guard {
            cross_site: false,
            host: false,
            allowed_hosts: Vec::new(),
        }
    }

    /// `Err((status, reason))` if the request must be refused: 403 for a
    /// cross-site request, 421 (Misdirected Request) for an unknown host
    /// name, so a client behind a proxy that answers 403 itself (the
    /// companion app behind Cloudflare Access) can tell the two apart.
    /// `host` and `sec_fetch_site` are the raw header values, "" if absent.
    pub fn check(&self, host: &str, sec_fetch_site: &str) -> Result<(), (u16, String)> {
        if self.cross_site {
            let site = sec_fetch_site.trim().to_ascii_lowercase();
            if site == "cross-site" || site == "same-site" {
                return Err((403, format!("Sec-Fetch-Site: {site}")));
            }
        }
        if self.host && !host.trim().is_empty() && !self.host_allowed(host) {
            return Err((421, format!("Host: {}", printable(host))));
        }
        Ok(())
    }

    fn host_allowed(&self, header: &str) -> bool {
        let Some(name) = host_name(header) else {
            return false;
        };
        if name.parse::<Ipv4Addr>().is_ok() || name.parse::<Ipv6Addr>().is_ok() {
            return true;
        }
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        if name.is_empty() {
            return false;
        }
        name == "localhost"
            || !name.contains('.')
            || LOCAL_SUFFIXES.iter().any(|s| name.ends_with(s))
            || self.allowed_hosts.contains(&name)
    }
}

/// The host part of a `Host` header: `[v6]:port`, `name:port` or `name`.
/// `None` if malformed.
fn host_name(header: &str) -> Option<&str> {
    let h = header.trim();
    if let Some(rest) = h.strip_prefix('[') {
        let (addr, after) = rest.split_once(']')?;
        let port_ok = after.is_empty()
            || after
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
        return port_ok.then_some(addr);
    }
    let name = match h.rsplit_once(':') {
        Some((n, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => n,
        Some(_) => return None,
        None => h,
    };
    let ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_');
    ok.then_some(name)
}

/// Check and normalise a configured `allowed_hosts` entry.
pub fn parse_allowed_host(entry: &str) -> Result<String, String> {
    let e = entry.trim().trim_end_matches('.').to_ascii_lowercase();
    let ok = !e.is_empty()
        && e.len() <= 253
        && !e.starts_with('.')
        && e.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_');
    if ok {
        Ok(e)
    } else {
        Err(format!(
            "allowed_hosts entry {entry:?} is not a host name (no port, scheme or path)"
        ))
    }
}

/// At most 80 characters, control characters replaced, for the log.
fn printable(s: &str) -> String {
    s.chars()
        .take(80)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard(hosts: &[&str]) -> Guard {
        Guard {
            allowed_hosts: hosts.iter().map(|h| h.to_string()).collect(),
            ..Guard::default()
        }
    }

    #[test]
    fn apps_ha_and_curl_still_work() {
        let g = Guard::default();
        // No Sec-Fetch-* and no Host (HTTP/1.0), or the Pi's address.
        assert!(g.check("", "").is_ok());
        assert!(g.check("192.168.1.20:2025", "").is_ok());
        assert!(g.check("raspberrypi:2025", "").is_ok());
    }

    #[test]
    fn cross_site_browser_requests_are_refused() {
        let g = Guard::default();
        for site in ["cross-site", "same-site", "Cross-Site"] {
            assert!(g.check("192.168.1.20:2025", site).is_err(), "{site}");
        }
        // The web app (same-origin) and a URL typed in the address bar.
        for site in ["same-origin", "none"] {
            assert!(g.check("192.168.1.20:2025", site).is_ok(), "{site}");
        }
    }

    #[test]
    fn ip_addresses_in_any_subnet_are_allowed() {
        let g = Guard::default();
        for h in [
            "10.0.0.5",
            "10.255.255.254:2025",
            "172.16.4.2:2025",
            "192.168.0.10",
            "100.64.1.2:2025",
            "127.0.0.1:2025",
            "[::1]:2025",
            "[fd00::1234]",
            "[fe80::1]:2025",
        ] {
            assert!(g.check(h, "").is_ok(), "{h}");
        }
    }

    #[test]
    fn local_names_are_allowed() {
        let g = Guard::default();
        for h in [
            "localhost:2025",
            "LOCALHOST",
            "raspberrypi",
            "ductbridge.local:2025",
            "pi.lan",
            "pi.home",
            "pi.home.arpa",
            "pi.internal",
            "pi.localdomain",
            "app.localhost",
            "ductbridge.local.",
        ] {
            assert!(g.check(h, "").is_ok(), "{h}");
        }
    }

    #[test]
    fn other_names_are_refused_unless_configured() {
        let g = Guard::default();
        for h in [
            "evil.example.com",
            "rebind.example.net:2025",
            "aircon.example.com",
            "example.local.example.com",
            "bad host",
            "[::1",
            "pi:port",
            ":2025",
        ] {
            assert!(g.check(h, "").is_err(), "{h}");
        }
        let g = guard(&["aircon.example.com"]);
        assert!(g.check("aircon.example.com", "").is_ok());
        assert!(g.check("AIRCON.example.com:443", "").is_ok());
        assert!(g.check("other.example.com", "").is_err());
    }

    #[test]
    fn each_check_can_be_switched_off() {
        let no_site = Guard {
            cross_site: false,
            ..Guard::default()
        };
        assert!(no_site.check("10.0.0.5", "cross-site").is_ok());
        assert!(no_site.check("evil.example.com", "").is_err());
        let no_host = Guard {
            host: false,
            ..Guard::default()
        };
        assert!(no_host.check("evil.example.com", "").is_ok());
        assert!(no_host.check("10.0.0.5", "cross-site").is_err());
        assert!(Guard::off().check("evil.example.com", "cross-site").is_ok());
    }

    #[test]
    fn allowed_host_entries_are_checked() {
        assert_eq!(
            parse_allowed_host(" Aircon.Example.com. ").unwrap(),
            "aircon.example.com"
        );
        for bad in [
            "",
            "https://aircon.example.com",
            "aircon.example.com:443",
            "a/b",
            ".x",
        ] {
            assert!(parse_allowed_host(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_logged_reason_is_printable() {
        let e = Guard::default().check("evil.example.com", "").unwrap_err();
        assert_eq!(e, (421, "Host: evil.example.com".to_string()));
        let e = Guard::default()
            .check("10.0.0.5", "cross-site")
            .unwrap_err();
        assert_eq!(e, (403, "Sec-Fetch-Site: cross-site".to_string()));
        assert_eq!(printable("a\u{7}b"), "a?b");
    }
}
