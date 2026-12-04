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
    /// A legacy XML reply (e.g. `<?xml …?><iZS10.3><request>…`), passed
    /// through untouched.
    LegacyXml(String),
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
}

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
        }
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
        let k = key_of(&record);
        self.queue.retain(|q| key_of(&q.record) != k);
        self.queue.push_back(TaggedWrite { record, tag });
    }

    /// Remove and return every write not yet confirmed by the box: the
    /// in-flight `setCAN` first, then the queue. Used when the session is
    /// replaced, so the caller can carry them over.
    pub fn take_pending_writes(&mut self) -> Vec<TaggedWrite> {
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
            self.events.push(Event::LegacyXml(f.payload.clone()));
            self.answered();
        }
        // Echoes of our own frames and anything unknown are ignored.
        None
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

/// A legacy XML reply from the box. Observed on a real box (firmware 6.2):
/// `<?xml version="1.0" encoding="UTF-8" ?><iZS10.3><request>getSystemData…`
/// in reply to `getSystemData`; the spec's examples start at `<request>`.
fn is_legacy_xml(p: &str) -> bool {
    let p = p.trim_start();
    p.starts_with("<?xml") || p.starts_with("<request>") || p.contains("<request>")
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
    fn a_legacy_xml_reply_ends_negotiation() {
        // Shape of a real box's reply (firmware 6.2), placeholder values.
        let xml = concat!(
            r#"<?xml version="1.0" encoding="UTF-8" ?><iZS10.3>"#,
            "<request>getSystemData</request><mac>000000abcdef</mac>",
            "<authenticated>1</authenticated><system><type>14</type>",
            "<CBrev>6.2</CBrev></system></iZS10.3>"
        );
        for reply in [xml, "<request>getSystemData</request>"] {
            let mut s = Session::new();
            assert_eq!(ping(&mut s).as_deref(), Some("getSystemData"));
            s.on_frame(&frame(reply));
            assert_eq!(s.phase(), Phase::Flushing, "{reply}");
            assert!(s
                .drain_events()
                .iter()
                .any(|e| matches!(e, Event::LegacyXml(_))));
            assert_eq!(
                ping(&mut s).as_deref(),
                Some("setCAN 0701000000600000000000000")
            );
        }
        // Anything else does not end negotiation.
        let mut s = Session::new();
        s.on_frame(&frame("hello"));
        assert_eq!(s.phase(), Phase::Negotiating);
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
