//! Read-only probe of a control box's legacy XML command channel.
//!
//! Some control boxes answer `setCAN` with `<request>Unknown</request>`: they
//! only speak the legacy XML channel (aa_interop `05-commands.md`). Before
//! anything is built on that channel, `ductbridge --probe FILE` records what
//! the box actually replies to a fixed list of read-only polls, one per Ping
//! slot. It never sends a `set…` command.
//!
//! Pure: frames in, the next payload to send out. The daemon binary does the
//! serial I/O and writes [`Probe::report`] to files.

use crate::frame::Frame;

/// Pings to wait for a reply before moving on to the next poll.
pub const MAX_TRIES: u8 = 3;

/// The read-only polls, in order.
pub fn commands() -> Vec<String> {
    let mut c = vec!["getSystemData".to_string()];
    c.extend((1..=10).map(|n| format!("getZoneData?zone={n}")));
    c.push("getClock".to_string());
    c
}

/// One poll and everything the box sent while it was outstanding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub command: String,
    /// Number of times the poll was sent.
    pub sent: u8,
    /// Frames received while it was outstanding: (CRC good, payload).
    pub replies: Vec<(bool, String)>,
}

#[derive(Debug)]
pub struct Probe {
    commands: Vec<String>,
    /// Index of the poll being worked on.
    next: usize,
    /// Whether the current poll has had a reply.
    answered: bool,
    pub entries: Vec<Entry>,
    pings: u64,
}

impl Default for Probe {
    fn default() -> Self {
        Self::new()
    }
}

impl Probe {
    pub fn new() -> Self {
        Probe {
            commands: commands(),
            next: 0,
            answered: false,
            entries: Vec::new(),
            pings: 0,
        }
    }

    pub fn is_done(&self) -> bool {
        self.next >= self.commands.len()
    }

    /// Pings seen so far.
    pub fn pings(&self) -> u64 {
        self.pings
    }

    /// Handle one frame. Returns the payload to send if this was a `Ping`
    /// and a poll is due.
    pub fn on_frame(&mut self, f: &Frame) -> Option<String> {
        if f.payload == "Ping" {
            if !f.crc_ok {
                return None;
            }
            self.pings += 1;
            return self.on_ping();
        }
        let cur = self.entries.get_mut(self.next)?;
        // Our own transmission read back by a half-duplex adapter.
        if f.crc_ok && f.payload == cur.command {
            return None;
        }
        cur.replies.push((f.crc_ok, f.payload.clone()));
        self.answered = true;
        None
    }

    fn on_ping(&mut self) -> Option<String> {
        if self.is_done() {
            return None;
        }
        if let Some(cur) = self.entries.get(self.next) {
            if self.answered || cur.sent >= MAX_TRIES {
                self.next += 1;
                self.answered = false;
                if self.is_done() {
                    return None;
                }
            }
        }
        let cmd = self.commands[self.next].clone();
        debug_assert!(cmd.starts_with("get"), "probe only polls");
        if self.entries.len() == self.next {
            self.entries.push(Entry {
                command: cmd.clone(),
                sent: 0,
                replies: Vec::new(),
            });
        }
        self.entries[self.next].sent += 1;
        Some(cmd)
    }

    /// Plain-text report. With `scrubbed`, identifying values are replaced
    /// by placeholders (see [`scrub`]) so the report can be shared.
    pub fn report(&self, version: &str, scrubbed: bool) -> String {
        let mut out = format!(
            "# ductbridge {version} probe ({}), {} Pings\n",
            if scrubbed {
                "scrubbed: safe to share"
            } else {
                "RAW: contains your system's identifiers, keep private"
            },
            self.pings
        );
        for e in &self.entries {
            out.push_str(&format!("\n> {}  (sent {}x)\n", e.command, e.sent));
            if e.replies.is_empty() {
                out.push_str("< (no reply)\n");
            }
            for (ok, p) in &e.replies {
                let p = if scrubbed { scrub(p) } else { p.clone() };
                out.push_str(&format!("<{} {p}\n", if *ok { "" } else { " BAD-CRC" }));
            }
        }
        out
    }
}

/// XML elements whose values identify a system or its people.
const PRIVATE_TAGS: [(&str, &str); 9] = [
    ("mac", "000000abcdef"),
    ("systemID", "0"),
    ("logoPIN", "0000"),
    ("dealerPhoneNumber", "0000000000"),
    ("name", "NAME"),
    ("ip", "0.0.0.0"),
    ("netmask", "0.0.0.0"),
    ("gateway", "0.0.0.0"),
    ("serialNumber", "SERIAL"),
];

/// Replace the values of [`PRIVATE_TAGS`] elements with placeholders.
pub fn scrub(xml: &str) -> String {
    let mut s = xml.to_string();
    for (tag, placeholder) in PRIVATE_TAGS {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        let mut from = 0;
        while let Some(i) = s[from..].find(&open).map(|i| i + from + open.len()) {
            let Some(j) = s[i..].find(&close).map(|j| j + i) else {
                break;
            };
            s.replace_range(i..j, placeholder);
            from = i + placeholder.len() + close.len();
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(p: &str) -> Frame {
        Frame {
            payload: p.to_string(),
            crc_ok: true,
        }
    }

    const PING: &str = "Ping";

    #[test]
    fn only_read_only_polls_are_sent() {
        let c = commands();
        assert_eq!(c.len(), 12);
        assert!(c.iter().all(|c| c.starts_with("get")), "{c:?}");
        assert!(!c.iter().any(|c| c.to_lowercase().contains("set")));
    }

    #[test]
    fn polls_advance_on_reply_and_after_max_tries() {
        let mut p = Probe::new();
        assert_eq!(p.on_frame(&frame(PING)).as_deref(), Some("getSystemData"));
        // Our echo is not a reply.
        p.on_frame(&frame("getSystemData"));
        assert_eq!(p.on_frame(&frame(PING)).as_deref(), Some("getSystemData"));
        p.on_frame(&frame(
            "<?xml version=\"1.0\" ?><iZS10.3><request>getSystemData</request></iZS10.3>",
        ));
        assert_eq!(
            p.on_frame(&frame(PING)).as_deref(),
            Some("getZoneData?zone=1")
        );
        // No reply: resent until MAX_TRIES, then skipped.
        for _ in 1..MAX_TRIES {
            assert_eq!(
                p.on_frame(&frame(PING)).as_deref(),
                Some("getZoneData?zone=1")
            );
        }
        assert_eq!(
            p.on_frame(&frame(PING)).as_deref(),
            Some("getZoneData?zone=2")
        );
        assert_eq!(p.entries[0].sent, 2);
        assert_eq!(p.entries[0].replies.len(), 1);
        assert_eq!(p.entries[1].sent, MAX_TRIES);
        assert!(p.entries[1].replies.is_empty());
    }

    #[test]
    fn runs_to_completion_and_stops_sending() {
        let mut p = Probe::new();
        let mut sent = Vec::new();
        for _ in 0..100 {
            if let Some(c) = p.on_frame(&frame(PING)) {
                p.on_frame(&frame(&format!("<request>{c}</request>")));
                sent.push(c);
            }
        }
        assert!(p.is_done());
        assert_eq!(sent, commands());
        assert_eq!(p.on_frame(&frame(PING)), None);
        // Bad-CRC Pings are ignored and frames after the end are not recorded.
        let mut q = Probe::new();
        assert_eq!(
            q.on_frame(&Frame {
                payload: PING.into(),
                crc_ok: false
            }),
            None
        );
        assert_eq!(q.pings(), 0);
    }

    #[test]
    fn report_keeps_bad_crc_replies_and_scrubs_on_request() {
        let mut p = Probe::new();
        p.on_frame(&frame(PING));
        p.on_frame(&Frame {
            payload: "<request>getSystemData</request><mac>d1e2f3a4b5c6</mac>".into(),
            crc_ok: false,
        });
        let raw = p.report("0.0.0", false);
        assert!(raw.contains("RAW") && raw.contains("d1e2f3a4b5c6") && raw.contains("BAD-CRC"));
        let shared = p.report("0.0.0", true);
        assert!(!shared.contains("d1e2f3a4b5c6"), "{shared}");
        assert!(shared.contains("<mac>000000abcdef</mac>"));
    }

    #[test]
    fn scrub_replaces_every_private_value() {
        let xml = "<system><name>AIRCON</name><mac>d1e2f3a4b5c6</mac><systemID>9</systemID>\
                   <logoPIN>1234</logoPIN><dealerPhoneNumber>0811112222</dealerPhoneNumber>\
                   <ip>10.0.0.5</ip><mode>1</mode></system><zone><name>Bedroom+Two</name></zone>";
        let s = scrub(xml);
        for secret in [
            "AIRCON",
            "d1e2f3a4b5c6",
            ">9<",
            "1234",
            "0811112222",
            "10.0.0.5",
            "Bedroom",
        ] {
            assert!(!s.contains(secret), "{secret} in {s}");
        }
        assert!(s.contains("<mode>1</mode>"));
        assert_eq!(s.matches("<name>NAME</name>").count(), 2);
        // Unterminated tags are left alone.
        assert_eq!(scrub("<mac>abc"), "<mac>abc");
    }
}
