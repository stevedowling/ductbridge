//! The tablet side of the control-box session, as a pure state machine.
//!
//! Feed every decoded frame to [`Session::on_frame`]. When the frame is a
//! `Ping`, it returns the single payload to transmit in the reply slot (or
//! `None` to stay silent). No I/O happens here, so the logic is fully testable.
//!
//! Behaviour follows the aa_interop spec §03 and observed bus traffic:
//! - reply priority: `ackCAN` > negotiation > resend > flush > writes > poll;
//! - `ackCAN 1` for a good checksum, `ackCAN 0` for a bad one;
//! - a `setCAN` with records stays in flight until a `getCAN 1` arrives, and
//!   is resent on later pings, up to [`MAX_RETRIES`];
//! - at most [`MAX_RECORDS`] records per `setCAN`;
//! - every firmware announcement (register 06) is answered with register 07.

use std::collections::{HashMap, VecDeque};

use crate::frame::Frame;
use crate::record::{parse_list, Record, UNIT_AIRCON};
use crate::registers::{firmware_ack, flush};

/// The original tablet never puts more than 25 records in one `setCAN`.
pub const MAX_RECORDS: usize = 25;
/// Resends of an unacknowledged `setCAN` before giving up on it.
pub const MAX_RETRIES: u8 = 3;
/// Pings to wait for a unit announcement after the global flush.
const UNIT_WAIT_PINGS: u32 = 10;
/// Pings after the global flush before giving up on the dump altogether
/// (e.g. the unit-scoped flush was never confirmed) and going Steady.
const FLUSH_TIMEOUT_PINGS: u32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Sending `getSystemData` until the box answers at all.
    Negotiating,
    /// Requesting the full register dump.
    Flushing,
    /// Normal operation.
    Steady,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    PhaseChanged(Phase),
    /// A register record received from the box.
    Register(Record),
    /// The box never confirmed these writes.
    WriteDropped(Vec<TaggedWrite>),
    /// The box accepted (`getCAN 1`) these writes.
    WriteConfirmed(Vec<TaggedWrite>),
    /// A frame with a bad checksum was received and ignored.
    BadChecksum(String),
    /// A legacy XML reply (e.g. `<?xml …?><iZS10.3><request>…`) that was
    /// not otherwise understood, passed through untouched.
    LegacyXml(String),
    /// The session switched to the legacy XML transport: the reason, and
    /// the box's `<mac>` as received (reported to clients as its id).
    LegacyTransport {
        why: String,
        mac: Option<String>,
    },
    /// A legacy session that started on the placeholder unit learnt the
    /// box's `<mac>`: records now come under `to`; drop those under `from`.
    LegacyUnit {
        from: (u8, u32),
        to: (u8, u32),
        mac: Option<String>,
    },
    /// A legacy command was sent; `verified` = listed in the spec.
    LegacyCommand {
        payload: String,
        verified: bool,
    },
    /// Something worth logging about the box's behaviour.
    LegacyNote {
        warn: bool,
        msg: String,
    },
    /// The box refused the unit's automatic fan.
    AutoFanUnsupported,
}

/// Key used to merge queued writes and the register mirror.
pub type RegKey = (u8, u32, u8, u8);

pub fn key_of(r: &Record) -> RegKey {
    let zone = if matches!(r.register, 0x03 | 0x04) {
        r.payload[0]
    } else {
        0
    };
    (r.unit_type, r.uid, r.register, zone)
}

/// A write and the caller's tag for it, reported back in
/// [`Event::WriteConfirmed`] / [`Event::WriteDropped`] so the caller can tell
/// submissions apart. The session's own writes are tagged 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaggedWrite {
    pub record: Record,
    pub tag: u64,
}

struct InFlight {
    payload: String,
    writes: Vec<TaggedWrite>,
    retries: u8,
}

pub struct Session {
    phase: Phase,
    /// `Some(crc_ok)` when a `getCAN` must be acknowledged on the next ping.
    pending_ack: Option<bool>,
    in_flight: Option<InFlight>,
    queue: VecDeque<TaggedWrite>,
    can2_busy: bool,
    global_flush_sent: bool,
    unit_flush_sent: bool,
    /// Units already sent a unit-scoped flush during this dump.
    flushed_units: Vec<(u8, u32)>,
    pings_since_flush: u32,
    /// `unit` was taken from a register-05 report (only an aircon sends
    /// system status), not just a firmware/unit announcement.
    unit_confirmed: bool,
    /// Primary aircon unit: (unit type, uid).
    unit: Option<(u8, u32)>,
    mirror: HashMap<RegKey, Record>,
    events: Vec<Event>,
    /// Set once the box turned out to speak only the legacy XML channel.
    legacy: Option<crate::legacy::Channel>,
    /// The legacy unit is the placeholder `07:00001` (no `<mac>` yet): the
    /// first reply with a usable `<mac>` replaces it.
    legacy_provisional: bool,
    /// A previous session's legacy unit and `<mac>`, used if the reply that
    /// switches this one to legacy has no usable `<mac>` (after a reconnect).
    legacy_hint: Option<LegacyId>,
}

/// A legacy box's unit and its `<mac>` as reported to clients.
pub type LegacyId = ((u8, u32), Option<String>);

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl Session {
    pub fn new() -> Self {
        Session {
            phase: Phase::Negotiating,
            pending_ack: None,
            in_flight: None,
            queue: VecDeque::new(),
            can2_busy: false,
            global_flush_sent: false,
            unit_flush_sent: false,
            flushed_units: Vec::new(),
            pings_since_flush: 0,
            unit_confirmed: false,
            unit: None,
            mirror: HashMap::new(),
            events: Vec::new(),
            legacy: None,
            legacy_provisional: false,
            legacy_hint: None,
        }
    }

    /// The unit and `<mac>` a previous session used on this legacy box, for
    /// a switching reply without a usable `<mac>`. Without one (and no hint)
    /// the unit is `07:00001`.
    pub fn set_legacy_hint(&mut self, unit: (u8, u32), mac: Option<String>) {
        self.legacy_hint = Some((unit, mac));
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The primary aircon unit, once the box has announced it.
    pub fn unit(&self) -> Option<(u8, u32)> {
        self.unit
    }

    /// Latest known value of every register.
    pub fn mirror(&self) -> &HashMap<RegKey, Record> {
        &self.mirror
    }

    /// Queue a register write. A queued write to the same register (and
    /// zone) is replaced, so only the latest value is sent.
    pub fn queue_write(&mut self, r: Record) {
        self.queue_tagged(r, 0);
    }

    /// [`queue_write`](Self::queue_write) with a caller tag. A replaced
    /// queued write is simply superseded (no event): its tag's submission
    /// lives on in the newer one.
    pub fn queue_tagged(&mut self, record: Record, tag: u64) {
        if let Some(ch) = self.legacy.as_mut() {
            ch.submit(
                TaggedWrite { record, tag },
                self.mirror.get(&key_of(&record)),
            );
            self.drain_legacy();
            return;
        }
        let k = key_of(&record);
        self.queue.retain(|q| key_of(&q.record) != k);
        self.queue.push_back(TaggedWrite { record, tag });
    }

    /// Remove and return every write not yet confirmed by the box: the
    /// in-flight `setCAN` first, then the queue. Used when the session is
    /// replaced, so the caller can carry them over.
    pub fn take_pending_writes(&mut self) -> Vec<TaggedWrite> {
        if let Some(ch) = self.legacy.as_mut() {
            return ch.take_pending_writes();
        }
        let mut out: Vec<TaggedWrite> = self.in_flight.take().map(|f| f.writes).unwrap_or_default();
        out.extend(self.queue.drain(..));
        out
    }

    pub fn drain_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    fn set_phase(&mut self, p: Phase) {
        if self.phase != p {
            self.phase = p;
            self.events.push(Event::PhaseChanged(p));
        }
    }

    /// Handle one frame. Returns the payload to send if this was a `Ping`.
    pub fn on_frame(&mut self, f: &Frame) -> Option<String> {
        let p = f.payload.as_str();
        if self.legacy.is_some() {
            return self.on_legacy_frame(f);
        }
        if p == "Ping" {
            return self.on_ping();
        }
        if let Some(rest) = p.strip_prefix("getCAN ") {
            self.on_get_can(rest, f.crc_ok);
        } else if !f.crc_ok {
            self.events.push(Event::BadChecksum(f.payload.clone()));
        } else if p.starts_with("CAN2 in use") {
            self.can2_busy = true;
            self.answered();
        } else if is_legacy_xml(p) {
            let req = crate::legacy::request(p);
            if self.phase == Phase::Negotiating && req == Some("getSystemData") {
                self.switch_to_legacy(p, "the control box answered getSystemData in XML");
            } else if self.phase != Phase::Negotiating && req == Some("Unknown") {
                self.switch_to_legacy(
                    p,
                    "the control box answered setCAN with <request>Unknown</request>",
                );
            } else {
                self.events.push(Event::LegacyXml(f.payload.clone()));
                self.answered();
            }
        }
        // Echoes of our own frames and anything unknown are ignored.
        None
    }

    /// Is the legacy XML transport in use?
    pub fn is_legacy(&self) -> bool {
        self.legacy.is_some()
    }

    /// The box only speaks the legacy XML channel: switch to it for the rest
    /// of the session. Register writes still queued are carried over.
    fn switch_to_legacy(&mut self, xml: &str, why: &str) {
        let (unit, mac) = crate::legacy::unit_for(xml)
            .or_else(|| self.legacy_hint.clone())
            .unwrap_or(((UNIT_AIRCON, 1), None));
        self.legacy_provisional = is_placeholder(unit, &mac);
        let mut carried: Vec<TaggedWrite> = self.take_pending_writes();
        // The session's own register-channel writes (flushes, acks) are
        // meaningless here.
        carried.retain(|w| w.tag != 0);
        self.pending_ack = None;
        self.can2_busy = false;
        self.legacy = Some(crate::legacy::Channel::new(unit));
        self.events.push(Event::LegacyTransport {
            why: why.to_string(),
            mac,
        });
        self.on_legacy_reply(xml);
        self.set_phase(Phase::Steady);
        for w in carried {
            self.queue_tagged(w.record, w.tag);
        }
    }

    fn on_legacy_frame(&mut self, f: &Frame) -> Option<String> {
        if f.payload == "Ping" {
            if !f.crc_ok {
                return None;
            }
            let out = self.legacy.as_mut().map(|ch| ch.on_ping());
            self.drain_legacy();
            return out;
        }
        if !f.crc_ok {
            self.events.push(Event::BadChecksum(f.payload.clone()));
        } else if crate::legacy::is_xml(&f.payload) {
            self.on_legacy_reply(&f.payload);
        }
        // Our own commands read back, and anything else, are ignored.
        None
    }

    fn on_legacy_reply(&mut self, xml: &str) {
        if self.legacy_provisional {
            self.learn_legacy_unit(xml);
        }
        let Some(ch) = self.legacy.as_mut() else {
            return;
        };
        let recs = ch.on_reply(xml, &self.mirror);
        if recs.is_empty() && !crate::legacy::is_refused(xml) {
            let known = matches!(
                crate::legacy::request(xml),
                Some("getSystemData" | "getZoneData" | "setSystemData" | "setZoneData")
            );
            if !known {
                self.events.push(Event::LegacyXml(xml.to_string()));
            }
        }
        for r in recs {
            if r.register == 0x05 && !self.unit_confirmed {
                self.unit = Some((r.unit_type, r.uid));
                self.unit_confirmed = true;
            }
            self.mirror.insert(key_of(&r), r);
            self.events.push(Event::Register(r));
        }
        self.drain_legacy();
    }

    /// Started on the placeholder unit: take the unit from the first reply
    /// with a usable `<mac>`, and forget what was learnt under the old one.
    fn learn_legacy_unit(&mut self, xml: &str) {
        let Some(ch) = self.legacy.as_mut() else {
            return;
        };
        let Some((to, mac)) = crate::legacy::unit_for(xml) else {
            return;
        };
        let from = ch.unit();
        self.legacy_provisional = is_placeholder(to, &mac);
        if to == from {
            return;
        }
        ch.set_unit(to);
        self.mirror.retain(|k, _| (k.0, k.1) != from);
        if self.unit == Some(from) {
            self.unit = None;
            self.unit_confirmed = false;
        }
        self.events.push(Event::LegacyUnit { from, to, mac });
    }

    fn drain_legacy(&mut self) {
        let Some(ch) = self.legacy.as_mut() else {
            return;
        };
        for o in std::mem::take(&mut ch.outcomes) {
            self.events.push(match o {
                crate::legacy::Outcome::Confirmed(v) => Event::WriteConfirmed(v),
                crate::legacy::Outcome::Dropped(v) => Event::WriteDropped(v),
                crate::legacy::Outcome::Note { warn, msg } => Event::LegacyNote { warn, msg },
                crate::legacy::Outcome::AutoFanUnsupported => Event::AutoFanUnsupported,
                crate::legacy::Outcome::Sent(c) => Event::LegacyCommand {
                    verified: c.verified(),
                    payload: c.payload,
                },
            });
        }
    }

    /// The box has answered a negotiation request.
    fn answered(&mut self) {
        if self.phase == Phase::Negotiating {
            self.set_phase(Phase::Flushing);
        }
    }

    fn on_get_can(&mut self, rest: &str, crc_ok: bool) {
        self.pending_ack = Some(crc_ok);
        self.can2_busy = false;
        if !crc_ok {
            self.events
                .push(Event::BadChecksum(format!("getCAN {rest}")));
            return;
        }
        self.answered();
        let (status, body) = rest.split_once(' ').unwrap_or((rest, ""));
        if status != "1" {
            // Nack: leave the in-flight write to be resent.
            return;
        }
        // The box accepted whatever we last sent.
        if let Some(done) = self.in_flight.take() {
            self.events.push(Event::WriteConfirmed(done.writes.clone()));
            if self.phase == Phase::Flushing
                && self.unit_flush_sent
                && done.writes.iter().any(|w| w.record.register == 0x06)
            {
                self.set_phase(Phase::Steady);
            }
        }
        for r in parse_list(body) {
            self.apply(r);
        }
    }

    fn apply(&mut self, r: Record) {
        // Only records addressed to the tablet (03, or 04 as also observed).
        if !matches!(r.dest, 0x03 | 0x04) {
            return;
        }
        if r.is_aircon() && r.uid != 0 {
            let u = (r.unit_type, r.uid);
            // Type 08 also covers RF devices, so an announcement is only a
            // guess; the unit that reports system status (05) is the aircon.
            if r.register == 0x05 && !self.unit_confirmed {
                self.unit = Some(u);
                self.unit_confirmed = true;
            } else if matches!(r.register, 0x06 | 0x0a) && self.unit.is_none() {
                self.unit = Some(u);
            }
        }
        if r.register == 0x06 {
            self.queue_write(firmware_ack(&r));
            let u = (r.unit_type, r.uid);
            if self.phase != Phase::Negotiating
                && r.is_aircon()
                && r.uid != 0
                && !self.flushed_units.contains(&u)
            {
                // Every announcing unit gets its own flush (once per
                // session), so the aircon's registers arrive even if an RF
                // device announced first, or the aircon announces only after
                // an earlier unit's flush already took us to Steady.
                self.queue_write(flush(r.unit_type, r.uid));
                self.flushed_units.push(u);
                self.unit_flush_sent = true;
            }
        }
        self.mirror.insert(key_of(&r), r);
        self.events.push(Event::Register(r));
    }

    fn send_records(&mut self, writes: Vec<TaggedWrite>) -> String {
        let payload = format!(
            "setCAN {}",
            writes
                .iter()
                .map(|w| w.record.to_string())
                .collect::<Vec<_>>()
                .join(" ")
        );
        self.in_flight = Some(InFlight {
            payload: payload.clone(),
            writes,
            retries: 0,
        });
        payload
    }

    fn on_ping(&mut self) -> Option<String> {
        // Every Ping after the global flush counts towards the dump timeout,
        // whatever this slot is then used for.
        if self.phase == Phase::Flushing && self.global_flush_sent {
            self.pings_since_flush += 1;
            if self.pings_since_flush > FLUSH_TIMEOUT_PINGS {
                // The dump never completed (e.g. the unit flush was never
                // confirmed); don't block writes forever.
                self.set_phase(Phase::Steady);
            }
        }
        // 1. Acknowledge a getCAN first.
        if let Some(ok) = self.pending_ack.take() {
            return Some(if ok { "ackCAN 1" } else { "ackCAN 0" }.to_string());
        }
        // 2. Negotiate.
        if self.phase == Phase::Negotiating {
            return Some("getSystemData".to_string());
        }
        // 3. Resend an unconfirmed write.
        if let Some(inf) = self.in_flight.as_mut() {
            if inf.retries < MAX_RETRIES {
                inf.retries += 1;
                return Some(inf.payload.clone());
            }
            let dropped = self.in_flight.take().unwrap();
            self.events.push(Event::WriteDropped(dropped.writes));
        }
        // 4. Start the register dump.
        if self.phase == Phase::Flushing {
            if !self.global_flush_sent {
                self.global_flush_sent = true;
                return Some(self.send_records(vec![TaggedWrite {
                    record: flush(UNIT_AIRCON, 0),
                    tag: 0,
                }]));
            }
            if !self.unit_flush_sent && self.pings_since_flush > UNIT_WAIT_PINGS {
                // No unit announced itself; carry on with what we have.
                self.set_phase(Phase::Steady);
            }
        }
        // 5. Queued writes, at most 25 per frame.
        if !self.queue.is_empty() {
            let n = self.queue.len().min(MAX_RECORDS);
            let batch: Vec<TaggedWrite> = self.queue.drain(..n).collect();
            return Some(self.send_records(batch));
        }
        // 6. Empty poll, unless the box said it is busy.
        if self.can2_busy {
            return None;
        }
        Some("setCAN ".to_string())
    }
}

/// The legacy unit used while the box's `<mac>` is unknown.
fn is_placeholder(unit: (u8, u32), mac: &Option<String>) -> bool {
    unit == (UNIT_AIRCON, 1) && mac.is_none()
}

/// A legacy XML reply from the box. Observed on a real box (firmware 6.2):
/// `<?xml version="1.0" encoding="UTF-8" ?><iZS10.3><request>getSystemData…`
/// in reply to `getSystemData`; the spec's examples start at `<request>`.
fn is_legacy_xml(p: &str) -> bool {
    crate::legacy::is_xml(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registers::{Fan, Mode, SystemStatus};

    fn frame(p: &str) -> Frame {
        Frame {
            payload: p.to_string(),
            crc_ok: true,
        }
    }
    fn ping(s: &mut Session) -> Option<String> {
        s.on_frame(&frame("Ping"))
    }

    /// Drive a session through negotiation and the dump for unit abcde.
    fn synced() -> Session {
        let mut s = Session::new();
        assert_eq!(ping(&mut s).as_deref(), Some("getSystemData"));
        s.on_frame(&frame("CAN2 in use"));
        assert_eq!(s.phase(), Phase::Flushing);
        assert_eq!(
            ping(&mut s).as_deref(),
            Some("setCAN 0701000000600000000000000")
        );
        s.on_frame(&frame("getCAN 1 0703abcde0602030100000000"));
        assert_eq!(ping(&mut s).as_deref(), Some("ackCAN 1"));
        // Firmware ack and unit-scoped flush go out together.
        assert_eq!(
            ping(&mut s).as_deref(),
            Some("setCAN 0701abcde0700000000000000 0701abcde0600000000000000")
        );
        s.on_frame(&frame(
            "getCAN 1 0703abcde0501010330000100 0703abcde0301e40030000000",
        ));
        assert_eq!(s.phase(), Phase::Steady);
        assert_eq!(ping(&mut s).as_deref(), Some("ackCAN 1"));
        s
    }

    #[test]
    fn full_startup_sequence() {
        let mut s = synced();
        assert_eq!(s.unit(), Some((0x07, 0xabcde)));
        assert_eq!(s.mirror().len(), 3);
        // Steady state: empty poll.
        assert_eq!(ping(&mut s).as_deref(), Some("setCAN "));
    }

    #[test]
    fn a_reply_without_mac_uses_the_legacy_hint() {
        let unknown =
            "<?xml version=\"1.0\" ?><iZS10.3><request>Unknown</request><ack>0</ack></iZS10.3>";
        let switch = |s: &mut Session| {
            s.on_frame(&frame("CAN2 in use"));
            ping(s);
            s.on_frame(&frame(unknown));
            assert!(s.is_legacy());
            s.drain_events()
        };
        let mut s = Session::new();
        s.set_legacy_hint((0x07, 0xabcde), Some("0000000abcde".into()));
        let ev = switch(&mut s);
        assert!(ev.iter().any(
            |e| matches!(e, Event::LegacyTransport { mac: Some(m), .. } if m == "0000000abcde")
        ));
        assert_eq!(ping(&mut s).as_deref(), Some("getSystemData"));
        let sys = crate::legacy::tests::SYSTEM.replace("<mac>0000000abcde</mac>", "");
        s.on_frame(&frame(&sys));
        assert_eq!(s.unit(), Some((0x07, 0xabcde)));
        // No hint: unit 1, nothing for clients.
        let mut s = Session::new();
        let ev = switch(&mut s);
        assert!(ev
            .iter()
            .any(|e| matches!(e, Event::LegacyTransport { mac: None, .. })));
        s.on_frame(&frame(&sys));
        assert_eq!(s.unit(), Some((0x07, 1)));
    }

    /// Cold start on a reply without `<mac>`: the placeholder unit is
    /// replaced by the first reply that has one (Copilot review, PR 74).
    #[test]
    fn a_later_mac_replaces_the_placeholder_unit() {
        let sys = crate::legacy::tests::SYSTEM;
        let no_mac = sys.replace("<mac>0000000abcde</mac>", "");
        let mut s = Session::new();
        assert_eq!(ping(&mut s).as_deref(), Some("getSystemData"));
        s.on_frame(&frame(&no_mac));
        assert_eq!(s.unit(), Some((0x07, 1)));
        let ev = s.drain_events();
        assert!(ev
            .iter()
            .any(|e| matches!(e, Event::LegacyTransport { mac: None, .. })));

        ping(&mut s);
        s.on_frame(&frame(sys));
        let ev = s.drain_events();
        assert!(ev.iter().any(|e| matches!(
            e,
            Event::LegacyUnit { from: (0x07, 1), to: (0x07, 0xabcde), mac: Some(m) }
                if m == "0000000abcde"
        )));
        assert_eq!(s.unit(), Some((0x07, 0xabcde)));
        assert!(s.mirror.keys().all(|k| k.1 == 0xabcde));
        // Learnt once: a later reply without <mac> changes nothing.
        ping(&mut s);
        s.on_frame(&frame(&no_mac));
        assert!(!s
            .drain_events()
            .iter()
            .any(|e| matches!(e, Event::LegacyUnit { .. })));
        assert_eq!(s.unit(), Some((0x07, 0xabcde)));
    }

    #[test]
    fn an_xml_system_reply_switches_to_the_legacy_transport() {
        let sys = crate::legacy::tests::SYSTEM;
        let mut s = Session::new();
        assert_eq!(ping(&mut s).as_deref(), Some("getSystemData"));
        s.on_frame(&frame(sys));
        assert!(s.is_legacy());
        assert_eq!(s.phase(), Phase::Steady);
        let ev = s.drain_events();
        assert!(ev.iter().any(
            |e| matches!(e, Event::LegacyTransport { mac: Some(m), .. } if m == "0000000abcde")
        ));
        assert!(ev
            .iter()
            .any(|e| matches!(e, Event::Register(r) if r.register == 0x05 && r.uid == 0xabcde)));
        assert_eq!(s.unit(), Some((0x07, 0xabcde)));
        // Polls the zones next, never setCAN.
        assert_eq!(ping(&mut s).as_deref(), Some("getZoneData?zone=1"));
        s.on_frame(&frame(&crate::legacy::tests::zone(
            1, 1, "24.0", "25.9", 48,
        )));
        assert!(s
            .drain_events()
            .iter()
            .any(|e| matches!(e, Event::Register(r) if r.register == 0x03)));
        // The spec's bare form also counts.
        let mut s = Session::new();
        s.on_frame(&frame("<request>getSystemData</request>"));
        assert!(s.is_legacy());
        // Other XML only ends negotiation (register transport).
        let mut s = Session::new();
        s.on_frame(&frame("<request>somethingElse</request>"));
        assert!(!s.is_legacy());
        assert_eq!(s.phase(), Phase::Flushing);
        assert_eq!(
            ping(&mut s).as_deref(),
            Some("setCAN 0701000000600000000000000")
        );
        // Anything else does not end negotiation.
        let mut s = Session::new();
        s.on_frame(&frame("hello"));
        assert_eq!(s.phase(), Phase::Negotiating);
    }

    #[test]
    fn set_can_answered_unknown_switches_to_legacy() {
        let mut s = Session::new();
        s.on_frame(&frame("CAN2 in use"));
        assert_eq!(
            ping(&mut s).as_deref(),
            Some("setCAN 0701000000600000000000000")
        );
        s.on_frame(&frame(
            "<?xml version=\"1.0\" ?><iZS10.3><request>Unknown</request><mac>0000000abcde</mac><ack>0</ack></iZS10.3>",
        ));
        assert!(s.is_legacy());
        assert_eq!(s.phase(), Phase::Steady);
        // The register flush is not carried over; polling starts.
        assert_eq!(ping(&mut s).as_deref(), Some("getSystemData"));
    }

    #[test]
    fn legacy_writes_go_out_as_commands_and_are_confirmed() {
        let mut s = Session::new();
        s.on_frame(&frame(crate::legacy::tests::SYSTEM));
        s.drain_events();
        let cur = *s.mirror().get(&(0x07, 0xabcde, 0x05, 0)).unwrap();
        let mut p = cur.payload;
        p[0] = 1; // on
        s.queue_tagged(
            Record {
                dest: 0x01,
                payload: p,
                ..cur
            },
            7,
        );
        assert_eq!(ping(&mut s).as_deref(), Some("setSystemData?airconOnOff=1"));
        assert!(s
            .drain_events()
            .iter()
            .any(|e| matches!(e, Event::LegacyCommand { verified: true, .. })));
        s.on_frame(&frame(
            &crate::legacy::tests::SYSTEM
                .replace("<airconOnOff>0<", "<airconOnOff>1<")
                .replace("getSystemData", "setSystemData"),
        ));
        let ev = s.drain_events();
        assert!(ev
            .iter()
            .any(|e| matches!(e, Event::WriteConfirmed(v) if v[0].tag == 7)));
        assert!(ev
            .iter()
            .any(|e| matches!(e, Event::Register(r) if r.register == 0x05 && r.payload[0] == 1)));
        // Carried writes survive into a new session's take.
        let mut p2 = p;
        p2[2] = 3;
        s.queue_tagged(
            Record {
                dest: 0x01,
                payload: p2,
                ..cur
            },
            8,
        );
        let carried = s.take_pending_writes();
        assert_eq!(carried.len(), 1);
        assert_eq!(carried[0].tag, 8);
    }

    #[test]
    fn keeps_negotiating_until_the_box_answers() {
        let mut s = Session::new();
        for _ in 0..5 {
            assert_eq!(ping(&mut s).as_deref(), Some("getSystemData"));
        }
    }

    #[test]
    fn bad_checksum_is_nacked_and_not_applied() {
        let mut s = synced();
        let before = s.mirror().len();
        s.on_frame(&Frame {
            payload: "getCAN 1 0703abcde0302640030000000".into(),
            crc_ok: false,
        });
        assert_eq!(ping(&mut s).as_deref(), Some("ackCAN 0"));
        assert_eq!(s.mirror().len(), before);
    }

    #[test]
    fn write_is_resent_until_confirmed_then_dropped() {
        let mut s = synced();
        let st = SystemStatus {
            on: false,
            mode: Mode::Cool,
            fan: Fan::Low,
            set_temp: 24.0,
            my_zone: 0,
            fresh_air: 0,
            rf_sys_id: 0,
        };
        s.queue_write(st.encode_write(0x07, 0xabcde).unwrap());
        let sent = ping(&mut s).unwrap();
        assert!(sent.starts_with("setCAN 0701abcde05"));
        // Box nacks: we ack the nack, then resend.
        s.on_frame(&frame("getCAN 0"));
        assert_eq!(ping(&mut s).as_deref(), Some("ackCAN 1"));
        for _ in 0..MAX_RETRIES {
            assert_eq!(ping(&mut s), Some(sent.clone()));
        }
        // Gives up and reports it.
        assert_eq!(ping(&mut s).as_deref(), Some("setCAN "));
        assert!(s
            .drain_events()
            .iter()
            .any(|e| matches!(e, Event::WriteDropped(_))));
    }

    #[test]
    fn confirmed_write_is_not_resent() {
        let mut s = synced();
        s.queue_write(crate::registers::flush(0x07, 0xabcde));
        ping(&mut s).unwrap();
        s.on_frame(&frame("getCAN 1 "));
        assert_eq!(ping(&mut s).as_deref(), Some("ackCAN 1"));
        assert_eq!(ping(&mut s).as_deref(), Some("setCAN "));
    }

    #[test]
    fn caps_records_per_frame_and_merges_duplicates() {
        let mut s = synced();
        for zone in 1..=10u8 {
            for pct in [10u8, 50] {
                let z = crate::registers::ZoneState {
                    zone,
                    open: true,
                    percent: pct,
                    sensor_type: 0,
                    set_temp: 24.0,
                    measured_temp: None,
                };
                s.queue_write(z.encode_write(0x07, 0xabcde).unwrap());
            }
        }
        // 10 zones x 2 values merge to 10 records, all with the latest value.
        let sent = ping(&mut s).unwrap();
        assert_eq!(sent.split(' ').count() - 1, 10);
        assert!(sent.split(' ').skip(1).all(|r| &r[13..15] == "b2")); // 0x80 | 50

        let mut s = synced();
        for i in 0..30u32 {
            s.queue_write(crate::registers::flush(0x07, i + 1));
        }
        let sent = ping(&mut s).unwrap();
        assert_eq!(sent.split(' ').count() - 1, MAX_RECORDS);
    }

    #[test]
    fn take_pending_writes_returns_in_flight_then_queue() {
        let mut s = synced();
        s.queue_write(crate::registers::flush(0x07, 1));
        ping(&mut s).unwrap(); // in flight
        s.queue_write(crate::registers::flush(0x07, 2));
        let uids: Vec<u32> = s
            .take_pending_writes()
            .iter()
            .map(|w| w.record.uid)
            .collect();
        assert_eq!(uids, [1, 2]);
        assert!(s.take_pending_writes().is_empty());
        assert_eq!(ping(&mut s).as_deref(), Some("setCAN "));
    }

    #[test]
    fn tags_come_back_on_confirm_and_drop() {
        let mut s = synced();
        let a = crate::registers::flush(0x07, 1);
        let b = crate::registers::flush(0x07, 2);
        s.queue_tagged(a, 7);
        ping(&mut s).unwrap();
        s.drain_events();
        s.on_frame(&frame("getCAN 1 "));
        let confirmed = TaggedWrite { record: a, tag: 7 };
        assert!(s
            .drain_events()
            .contains(&Event::WriteConfirmed(vec![confirmed])));
        ping(&mut s).unwrap(); // ackCAN
        s.queue_tagged(b, 8);
        for _ in 0..=MAX_RETRIES {
            ping(&mut s).unwrap();
        }
        ping(&mut s);
        let dropped = TaggedWrite { record: b, tag: 8 };
        assert!(s
            .drain_events()
            .contains(&Event::WriteDropped(vec![dropped])));
    }

    #[test]
    fn a_newer_queued_write_supersedes_the_older_tag() {
        let mut s = synced();
        let w = crate::registers::flush(0x07, 1);
        s.queue_tagged(w, 1);
        s.queue_tagged(w, 2);
        let tags: Vec<u64> = s.take_pending_writes().iter().map(|w| w.tag).collect();
        assert_eq!(tags, [2]);
    }

    #[test]
    fn goes_steady_if_the_unit_flush_is_never_confirmed() {
        let mut s = Session::new();
        ping(&mut s);
        s.on_frame(&frame("CAN2 in use"));
        ping(&mut s); // global flush
        s.on_frame(&frame("getCAN 1 0703abcde0602030100000000"));
        // The firmware ack + unit flush are nacked every time and dropped.
        for _ in 0..60 {
            if ping(&mut s).is_some_and(|p| p.starts_with("setCAN 07")) {
                s.on_frame(&frame("getCAN 0"));
            }
        }
        assert_eq!(s.phase(), Phase::Steady);
    }

    #[test]
    fn dump_timeout_counts_pings_spent_on_acks() {
        let mut s = Session::new();
        ping(&mut s);
        s.on_frame(&frame("CAN2 in use"));
        ping(&mut s); // global flush
        s.on_frame(&frame("getCAN 1 0703abcde0602030100000000"));
        // A getCAN before every Ping: every slot goes to an ackCAN.
        for _ in 0..=FLUSH_TIMEOUT_PINGS {
            s.on_frame(&frame("getCAN 0"));
            assert_eq!(ping(&mut s).as_deref(), Some("ackCAN 1"));
        }
        assert_eq!(s.phase(), Phase::Steady);
    }

    #[test]
    fn late_announcing_unit_is_flushed_in_steady() {
        let mut s = Session::new();
        ping(&mut s);
        s.on_frame(&frame("CAN2 in use"));
        ping(&mut s);
        s.on_frame(&frame("getCAN 1 0803fffff0602030500000000"));
        ping(&mut s); // ackCAN
        ping(&mut s).unwrap(); // RF device's fw ack + flush
        s.on_frame(&frame("getCAN 1 ")); // confirmed -> Steady
        assert_eq!(s.phase(), Phase::Steady);
        // The aircon announces only now, in a later reply.
        s.on_frame(&frame("getCAN 1 0803abcde0602030400000000"));
        ping(&mut s); // ackCAN
        let sent = ping(&mut s).unwrap();
        assert!(sent.contains("0801abcde0600000000000000"), "{sent}");
        // Re-announcing does not flush again.
        s.on_frame(&frame("getCAN 1 0803abcde0602030400000000"));
        ping(&mut s);
        let sent = ping(&mut s).unwrap();
        assert!(!sent.contains("0801abcde06"), "{sent}");
    }

    #[test]
    fn primary_unit_is_the_one_reporting_status() {
        let mut s = Session::new();
        ping(&mut s);
        s.on_frame(&frame("CAN2 in use"));
        ping(&mut s);
        // An RF device announces before the aircon.
        s.on_frame(&frame(
            "getCAN 1 0803fffff0602030500000000 0803abcde0602030400000000",
        ));
        assert_eq!(s.unit(), Some((0x08, 0xfffff)));
        ping(&mut s); // ackCAN
                      // Both units get firmware acks and their own flush.
        let sent = ping(&mut s).unwrap();
        for r in [
            "0801fffff0700000000000000",
            "0801fffff0600000000000000",
            "0801abcde0700000000000000",
            "0801abcde0600000000000000",
        ] {
            assert!(sent.contains(r), "{sent}");
        }
        s.on_frame(&frame("getCAN 1 0803abcde0501010330000100"));
        assert_eq!(s.unit(), Some((0x08, 0xabcde)));
        // A later status from another unit does not move it again.
        s.on_frame(&frame("getCAN 1 0803fffff0501010330000100"));
        assert_eq!(s.unit(), Some((0x08, 0xabcde)));
    }

    #[test]
    fn stays_quiet_while_box_is_busy() {
        let mut s = synced();
        s.on_frame(&frame("CAN2 in use"));
        assert_eq!(ping(&mut s), None);
    }

    #[test]
    fn falls_back_to_steady_if_no_unit_announces() {
        let mut s = Session::new();
        ping(&mut s);
        s.on_frame(&frame("CAN2 in use"));
        ping(&mut s); // global flush
        s.on_frame(&frame("getCAN 1 "));
        for _ in 0..30 {
            ping(&mut s);
        }
        assert_eq!(s.phase(), Phase::Steady);
    }
}
