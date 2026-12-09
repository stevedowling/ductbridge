//! A simulated control box, for trying ductbridge (and the apps that talk to
//! it) without the real hardware: `ductbridge --simulate`.
//!
//! It speaks the bus protocol as the CB does (per the aa_interop spec and
//! observed traffic): Ping about once a second, `CAN2 in use` in answer to
//! `getSystemData`, no reply to the 07 global flush and the register dump on
//! the dump request or a unit flush, and `getCAN 1`
//! replies that apply register 05 / 03 writes. Zone temperatures drift
//! towards their setpoints while the unit runs, so features such as climate
//! control and MyAuto have something to do.
//!
//! [`SimBox::new_legacy`] (`--simulate-legacy`) instead behaves like an older
//! box that only speaks the legacy XML channel, as observed on a real one
//! (firmware 6.2, captured with `ductbridge --probe`): XML replies to
//! `getSystemData` / `getZoneData`, one reply per `setSystemData` /
//! `setZoneData` command echoing the new state, `<ack>0</ack>` for zones it
//! does not have and installer-only settings, `<request>Unknown</request>`
//! for `setCAN`, and a Ping about every 150 ms.
//!
//! [`SimBox`] is pure (bytes and time in, bytes out); [`SimLink`] wraps it as
//! a `Read + Write` link for [`bridge::run`](crate::bridge::run).

use std::collections::{BTreeSet, VecDeque};
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use crate::frame::{encode, Decoder};
use crate::record::{parse_list, Record, DEST_CB, UNIT_AIRCON};

/// Placeholder unit (never a real system's id).
pub const SIM_UNIT: (u8, u32) = (0x07, 0xabcde);
const PING_EVERY: Duration = Duration::from_secs(1);
/// Ping interval of the observed legacy box while a tablet answers.
const LEGACY_PING_EVERY: Duration = Duration::from_millis(150);
/// Placeholder `<mac>` of the simulated legacy box (unit id abcde).
const LEGACY_MAC: &str = "0000000abcde";
/// Delay before the box answers a tablet frame (well inside the slot).
const REPLY_DELAY: Duration = Duration::from_millis(20);
/// Temperature drift step interval.
const DRIFT_EVERY: Duration = Duration::from_secs(10);
/// Re-report the status this often even if nothing changed, so the unit
/// stays online (the tablet marks it offline after 80 s of silence).
const HEARTBEAT: Duration = Duration::from_secs(30);
/// While a zone has no sensor, a wireless sensor asks to pair this often
/// (register 12, the aa_interop example's sensor 01613d).
const PAIR_EVERY: Duration = Duration::from_secs(20);
/// The simulated wireless sensor waiting to be paired.
pub const SIM_SENSOR: u32 = 0x01613d;
/// Register 02 payload: unit type 0x13, activation status 0, dictionary
/// firmware 19.62 (made-up values, aa_interop layout).
pub const SIM_UNIT_INFO: [u8; 7] = [0x13, 0, 19, 62, 0, 0, 0];
/// Room temperature the zones drift to when not conditioned.
const AMBIENT: f32 = 26.0;

/// Register keys the box tracks: (register, zone).
type Key = (u8, u8);

pub struct SimBox {
    /// Register 05 payload.
    status: [u8; 7],
    /// Register 03 payload per zone (index = zone − 1).
    zones: Vec<[u8; 7]>,
    /// Measured temperature per zone (sensor zones only).
    measured: Vec<Option<f32>>,
    decoder: Decoder,
    out: VecDeque<(Instant, Vec<u8>)>,
    next_ping: Instant,
    next_drift: Instant,
    next_heartbeat: Instant,
    next_pair: Instant,
    /// Filter clean warning (register 01 byte 6 / `filterCleanWarning`).
    filter: u8,
    /// Damper limits (min, max) per zone (register 04 bytes 1–2).
    dampers: Vec<(u8, u8)>,
    /// Registers changed since last reported.
    dirty: BTreeSet<Key>,
    /// Speak the legacy XML channel instead of CAN2 registers.
    legacy: bool,
}

fn temp_bytes(t: f32) -> (u8, u8) {
    let tenths = (t * 10.0).round() as i32;
    ((tenths / 10) as u8, (tenths % 10) as u8)
}

impl SimBox {
    /// Four zones: 1 and 2 with temperature sensors, 3 and 4 damper-only.
    /// Unit off, cool, fan medium, 24 °C, no MyZone, fresh air fitted (off).
    pub fn new(now: Instant) -> Self {
        let zone = |n: u8, open: bool, pct: u8, sensor: u8, set: f32| {
            [
                n,
                u8::from(open) << 7 | pct,
                sensor,
                (set * 2.0) as u8,
                0,
                0,
                0,
            ]
        };
        let mut b = SimBox {
            status: [0, 1, 2, 48, 0, 1, 0],
            zones: vec![
                zone(1, true, 100, 2, 23.0),
                zone(2, true, 100, 2, 22.0),
                zone(3, true, 60, 0, 24.0),
                zone(4, false, 0, 0, 24.0),
            ],
            measured: vec![Some(25.4), Some(27.1), None, None],
            decoder: Decoder::new(),
            out: VecDeque::new(),
            next_ping: now + PING_EVERY,
            next_drift: now + DRIFT_EVERY,
            next_heartbeat: now + HEARTBEAT,
            next_pair: now + PAIR_EVERY,
            filter: 0,
            dampers: vec![(0, 100); 4],
            dirty: BTreeSet::new(),
            legacy: false,
        };
        b.write_measured();
        b
    }

    /// The same system, as an older box that only speaks legacy XML.
    pub fn new_legacy(now: Instant) -> Self {
        let mut b = SimBox::new(now);
        b.legacy = true;
        b.next_ping = now + LEGACY_PING_EVERY;
        b
    }

    fn ping_every(&self) -> Duration {
        if self.legacy {
            LEGACY_PING_EVERY
        } else {
            PING_EVERY
        }
    }

    fn xml(&self, request: &str, body: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" ?><iZS10.3><request>{request}</request><mac>{LEGACY_MAC}</mac><authenticated>1</authenticated>{body}</iZS10.3>"#
        )
    }

    fn xml_refused(&self, request: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" ?><iZS10.3><request>{request}</request><mac>{LEGACY_MAC}</mac><ack>0</ack><authenticated>1</authenticated></iZS10.3>"#
        )
    }

    fn xml_system(&self, request: &str) -> String {
        let s = self.status;
        let n = self.zones.len();
        self.xml(
            request,
            &format!(
                "<system><type>14</type><name>AIRCON</name><CBrev>6.2</CBrev>\
                 <zoneStationHasUnitControl>25</zoneStationHasUnitControl><unitcontrol>\
                 <airconOnOff>{}</airconOnOff><fanSpeed>{}</fanSpeed><mode>{}</mode>\
                 <unitControlTempsSetting>{}</unitControlTempsSetting>\
                 <centralActualTemp>0.0</centralActualTemp>\
                 <centralDesiredTemp>{:.1}</centralDesiredTemp><airConErrorCode></airConErrorCode>\
                 <activationCodeStatus>0</activationCodeStatus><numberOfZones>{n}</numberOfZones>\
                 <filterCleanWarning>{}</filterCleanWarning></unitcontrol><zs103TechSettings>\
                 <numberofConstantZones>1</numberofConstantZones><zsConstantZone1>1</zsConstantZone1>\
                 <zsConstantZone2>0</zsConstantZone2><zsConstantZone3>0</zsConstantZone3>\
                 <systemID>{}</systemID><FAstatus>{}</FAstatus></zs103TechSettings></system>",
                s[0],
                s[2],
                s[1],
                s[4],
                s[3] as f32 / 2.0,
                self.filter,
                s[6],
                s[5],
            ),
        )
    }

    fn xml_zone(&self, request: &str, n: u8) -> String {
        let z = self.zones[n as usize - 1];
        let sensor = self.measured[n as usize - 1];
        self.xml(
            request,
            &format!(
                "<zone{n}><name>ZONE {n}</name><setting>{}</setting>\
                 <userPercentSetting>{}</userPercentSetting><maxDamper>{}</maxDamper>\
                 <minDamper>{}</minDamper><userPercentAvail>1</userPercentAvail>\
                 <actualTemp>{:.1}</actualTemp><desiredTemp>{:.1}</desiredTemp>\
                 <RFstrength>{}</RFstrength><hasLowBatt>0</hasLowBatt>\
                 <hasClimateControl>{}</hasClimateControl><tempSensorClash>0</tempSensorClash>\
                 <motionCurrentState>0</motionCurrentState></zone{n}>",
                u8::from(z[1] & 0x80 != 0),
                z[1] & 0x7f,
                self.dampers[n as usize - 1].1,
                self.dampers[n as usize - 1].0,
                sensor.unwrap_or(0.0),
                z[3] as f32 / 2.0,
                if sensor.is_some() { 50 } else { 0 },
                u8::from(sensor.is_some()),
            ),
        )
    }

    /// A legacy command from the tablet (ductbridge).
    fn on_legacy(&mut self, p: &str, now: Instant) {
        let (cmd, query) = p.split_once('?').unwrap_or((p, ""));
        let params: Vec<(&str, &str)> = query
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .collect();
        let get = |k: &str| params.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
        let reply = match cmd {
            "getSystemData" => self.xml_system("getSystemData"),
            "getZoneData" => match get("zone").and_then(|z| z.parse::<u8>().ok()) {
                Some(n) if (1..=self.zones.len() as u8).contains(&n) => {
                    self.xml_zone("getZoneData", n)
                }
                _ => self.xml_refused("getZoneData"),
            },
            "getClock" => self.xml(
                "getClock",
                "<dateAndTime><systemDateYear>2026</systemDateYear><systemDateMonth>1</systemDateMonth>\
                 <systemDateDayOfMonth>1</systemDateDayOfMonth><systemTimeHours24>12</systemTimeHours24>\
                 <systemTimeMinutes>0</systemTimeMinutes><systemTimeDayOfWeek>4</systemTimeDayOfWeek></dateAndTime>",
            ),
            "setSystemData" => {
                let mut ok = !params.is_empty();
                for (k, v) in &params {
                    let n: Option<f32> = v.parse().ok();
                    let byte = n.map(|n| n as u8);
                    match (*k, byte) {
                        ("airconOnOff", Some(b @ 0..=1)) => self.status[0] = b,
                        ("mode", Some(b @ 1..=5)) => self.status[1] = b,
                        ("fanSpeed", Some(b @ 1..=5)) => self.status[2] = b,
                        ("centralDesiredTemp", _) if n.is_some_and(|t| (16.0..=32.0).contains(&t)) => {
                            self.status[3] = (n.unwrap() * 2.0).round() as u8
                        }
                        ("unitControlTempsSetting", Some(b)) if b as usize <= self.zones.len() => {
                            self.status[4] = b
                        }
                        ("FAstatus", Some(b @ 1..=2)) => self.status[5] = b,
                        ("filterCleanWarning", Some(0)) => self.filter = 0,
                        _ => ok = false,
                    }
                }
                if ok {
                    self.xml_system("setSystemData")
                } else {
                    self.xml_refused("setSystemData")
                }
            }
            "setZoneData" => {
                let n = get("zone").and_then(|z| z.parse::<u8>().ok());
                match n {
                    Some(n) if (1..=self.zones.len() as u8).contains(&n) => {
                        let mut ok = params.len() > 1;
                        for (k, v) in params.iter().filter(|(k, _)| *k != "zone") {
                            let x: Option<f32> = v.parse().ok();
                            let z = &mut self.zones[n as usize - 1];
                            match (*k, x) {
                                ("zoneSetting", Some(b)) if b == 0.0 || b == 1.0 => {
                                    z[1] = (z[1] & 0x7f) | if b == 1.0 { 0x80 } else { 0 }
                                }
                                ("userPercentSetting", Some(p)) if (0.0..=100.0).contains(&p) => {
                                    z[1] = (z[1] & 0x80) | p as u8
                                }
                                ("desiredTemp", Some(t)) if (16.0..=32.0).contains(&t) => {
                                    z[3] = (t * 2.0).round() as u8
                                }
                                ("maxDamper", Some(m)) if (0.0..=100.0).contains(&m) => {
                                    self.dampers[n as usize - 1].1 = m as u8
                                }
                                ("minDamper", Some(m)) if (0.0..=100.0).contains(&m) => {
                                    self.dampers[n as usize - 1].0 = m as u8
                                }
                                _ => ok = false,
                            }
                        }
                        if ok {
                            self.xml_zone("setZoneData", n)
                        } else {
                            self.xml_refused("setZoneData")
                        }
                    }
                    _ => self.xml_refused("setZoneData"),
                }
            }
            _ if cmd.starts_with("setCAN") => self.xml_refused("Unknown"),
            _ => return, // ackCAN, echoes: nothing to answer
        };
        self.send(&reply, now);
    }

    fn rec(&self, register: u8, payload: [u8; 7]) -> Record {
        Record {
            unit_type: SIM_UNIT.0,
            dest: 0x03,
            uid: SIM_UNIT.1,
            register,
            payload,
        }
    }

    fn record_for(&self, (register, zone): Key) -> Record {
        let n = self.zones.len() as u8;
        match register {
            0x01 => self.rec(0x01, [0x20, n, 1, 1, 0, 0, self.filter]),
            0x03 => self.rec(0x03, self.zones[zone as usize - 1]),
            0x04 => {
                let (min, max) = self.dampers[zone as usize - 1];
                let rssi = if self.measured[zone as usize - 1].is_some() {
                    50
                } else {
                    0
                };
                self.rec(0x04, [zone, min, max, 0, 0, 0, rssi])
            }
            0x05 => self.rec(0x05, self.status),
            // Unit type 0x13, no activation code, dictionary firmware 19.62
            // (placeholder values in the aa_interop register 02 layout).
            0x02 => self.rec(0x02, SIM_UNIT_INFO),
            0x12 => {
                let [_, a, b, c] = SIM_SENSOR.to_be_bytes();
                self.rec(0x12, [a, b, c, 0x40, 0x0e, 0, 0]) // pair bit, rev 14
            }
            _ => self.rec(0x06, [2, 3, 3, 0, 0, 0, 0]), // firmware 2.3, cb type 3
        }
    }

    fn full_dump(&self) -> Vec<Record> {
        let mut v = vec![
            self.record_for((0x01, 0)),
            self.record_for((0x02, 0)),
            self.record_for((0x05, 0)),
        ];
        for z in 1..=self.zones.len() as u8 {
            v.push(self.record_for((0x03, z)));
            v.push(self.record_for((0x04, z)));
        }
        v
    }

    fn write_measured(&mut self) {
        for (i, m) in self.measured.iter().enumerate() {
            if let Some(t) = m {
                let (int, dec) = temp_bytes(*t);
                self.zones[i][4] = int;
                self.zones[i][5] = dec;
            }
        }
    }

    fn send(&mut self, payload: &str, now: Instant) {
        self.out.push_back((now + REPLY_DELAY, encode(payload)));
    }

    fn reply(&mut self, recs: &[Record], now: Instant) {
        let body: Vec<String> = recs.iter().map(|r| r.to_string()).collect();
        self.send(&format!("getCAN 1 {}", body.join(" ")), now);
    }

    /// Bytes the tablet (ductbridge) transmitted.
    pub fn on_tx(&mut self, bytes: &[u8], now: Instant) {
        self.decoder.push(bytes);
        while let Some(f) = self.decoder.next_frame() {
            if !f.crc_ok {
                continue;
            }
            let p = f.payload.as_str();
            if self.legacy {
                self.on_legacy(p, now);
                continue;
            }
            if p == "getSystemData" {
                self.send("CAN2 in use", now);
            } else if let Some(body) = p.strip_prefix("setCAN") {
                self.on_set_can(body.trim_start(), now);
            }
            // ackCAN and anything else: nothing to answer.
        }
    }

    fn on_set_can(&mut self, body: &str, now: Instant) {
        let mut out: Vec<Record> = Vec::new();
        let writes = parse_list(body);
        for w in &writes {
            if w.dest != DEST_CB {
                continue;
            }
            match w.register {
                // As cb-daemon saw on a MyAir5 box: the 07 global flush gets
                // no reply, the 08 dump request and a unit flush get the
                // firmware announcement and every register.
                0x06 if w.uid == 0 && w.unit_type == UNIT_AIRCON => return,
                0x06 if w.uid == 0 || w.uid == SIM_UNIT.1 => {
                    out.push(self.record_for((0x06, 0)));
                    out.extend(self.full_dump());
                }
                0x05 if w.uid == SIM_UNIT.1 => {
                    let keep = self.status[6];
                    self.status = w.payload;
                    self.status[6] = keep;
                    out.push(self.record_for((0x05, 0)));
                    self.dirty.remove(&(0x05, 0));
                }
                0x03 if w.uid == SIM_UNIT.1 => {
                    let n = w.payload[0];
                    if (1..=self.zones.len() as u8).contains(&n) {
                        let z = &mut self.zones[n as usize - 1];
                        z[1] = w.payload[1];
                        z[3] = w.payload[3];
                        out.push(self.record_for((0x03, n)));
                        self.dirty.remove(&(0x03, n));
                    }
                }
                // Filter reset: zone configuration echoed, filter flag 0.
                0x01 if w.uid == SIM_UNIT.1 => {
                    let n = self.zones.len() as u8;
                    if w.payload == [0x11, n, 1, 1, 0, 0, 0] {
                        self.filter = 0;
                    }
                    out.push(self.record_for((0x01, 0)));
                }
                // Damper limits.
                0x04 if w.uid == SIM_UNIT.1 => {
                    let n = w.payload[0];
                    if (1..=self.zones.len() as u8).contains(&n) && w.payload[1] <= w.payload[2] {
                        self.dampers[n as usize - 1] = (w.payload[1], w.payload[2]);
                        out.push(self.record_for((0x04, n)));
                        self.dirty.remove(&(0x04, n));
                    }
                }
                // Attach the waiting sensor to a zone: it now reports there.
                0x12 if w.uid == SIM_UNIT.1 => {
                    let sensor = u32::from_be_bytes([0, w.payload[0], w.payload[1], w.payload[2]]);
                    let n = w.payload[3];
                    if sensor == SIM_SENSOR && (1..=self.zones.len() as u8).contains(&n) {
                        let i = n as usize - 1;
                        self.zones[i][2] = 2;
                        self.measured[i].get_or_insert(AMBIENT);
                        self.write_measured();
                        out.push(self.record_for((0x03, n)));
                        self.dirty.remove(&(0x03, n));
                    }
                }
                _ => {}
            }
        }
        if writes.is_empty() {
            // Empty poll: report what changed; with nothing changed a real
            // box still answers, with an empty `getCAN 1 ` (bus capture,
            // `frame::tests`).
            let keys: Vec<Key> = std::mem::take(&mut self.dirty).into_iter().collect();
            out = keys.into_iter().map(|k| self.record_for(k)).collect();
        }
        self.reply(&out, now);
    }

    fn drift(&mut self) {
        let on = self.status[0] == 1;
        let conditioning = on && matches!(self.status[1], 1 | 2);
        for i in 0..self.zones.len() {
            let Some(t) = self.measured[i] else { continue };
            let z = self.zones[i];
            let open = z[1] & 0x80 != 0 && z[1] & 0x7f > 0;
            let target = if conditioning && open {
                z[3] as f32 / 2.0
            } else {
                AMBIENT
            };
            let step = if (target - t).abs() < 0.1 {
                target - t
            } else {
                0.1f32.copysign(target - t)
            };
            if step != 0.0 {
                self.measured[i] = Some(t + step);
                self.dirty.insert((0x03, i as u8 + 1));
            }
        }
        self.write_measured();
    }

    /// The next bytes the box sends, if any are due by `now`.
    pub fn poll(&mut self, now: Instant) -> Option<Vec<u8>> {
        if now >= self.next_drift {
            self.next_drift = now + DRIFT_EVERY;
            self.drift();
        }
        if now >= self.next_heartbeat {
            self.next_heartbeat = now + HEARTBEAT;
            self.dirty.insert((0x05, 0));
        }
        if now >= self.next_pair {
            self.next_pair = now + PAIR_EVERY;
            if !self.legacy && self.zones.iter().any(|z| z[2] == 0) {
                self.dirty.insert((0x12, 0));
            }
        }
        if self.out.front().is_some_and(|(t, _)| *t <= now) {
            return self.out.pop_front().map(|(_, b)| b);
        }
        if now >= self.next_ping {
            self.next_ping = now + self.ping_every();
            return Some(encode("Ping"));
        }
        None
    }

    /// When something is next due.
    pub fn next_due(&self) -> Instant {
        let mut t = self.next_ping;
        if let Some((r, _)) = self.out.front() {
            t = t.min(*r);
        }
        t
    }
}

/// [`SimBox`] as a serial-port stand-in for [`bridge::run`](crate::bridge::run).
pub struct SimLink {
    sim: SimBox,
    /// Bytes of a frame that did not fit in the caller's last buffer.
    unread: VecDeque<u8>,
}

impl SimLink {
    pub fn new() -> Self {
        SimLink {
            sim: SimBox::new(Instant::now()),
            unread: VecDeque::new(),
        }
    }

    /// A simulated legacy (XML-only) box.
    pub fn new_legacy() -> Self {
        SimLink {
            sim: SimBox::new_legacy(Instant::now()),
            unread: VecDeque::new(),
        }
    }
}

impl Default for SimLink {
    fn default() -> Self {
        Self::new()
    }
}

/// Like a serial read with a 20 ms timeout.
const READ_TIMEOUT: Duration = Duration::from_millis(20);

impl Read for SimLink {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let deadline = Instant::now() + READ_TIMEOUT;
        loop {
            if self.unread.is_empty() {
                if let Some(bytes) = self.sim.poll(Instant::now()) {
                    self.unread.extend(bytes);
                }
            }
            if !self.unread.is_empty() {
                // Hand out what fits; keep the rest for the next read.
                let n = self.unread.len().min(buf.len());
                for (dst, src) in buf.iter_mut().zip(self.unread.drain(..n)) {
                    *dst = src;
                }
                return Ok(n);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let wait = self
                .sim
                .next_due()
                .min(deadline)
                .saturating_duration_since(now);
            std::thread::sleep(wait.max(Duration::from_millis(1)));
        }
    }
}

impl Write for SimLink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.sim.on_tx(buf, Instant::now());
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{self, ApiInfo};
    use crate::bridge::{Bridge, TxMode};
    use crate::session::Phase;
    use serde_json::json;

    /// Run the bridge against the simulated box for `secs` of simulated time.
    fn drive(b: &mut Bridge, sim: &mut SimBox, t: &mut Instant, secs: u64) {
        let end = *t + Duration::from_secs(secs);
        while *t < end {
            *t += Duration::from_millis(10);
            while let Some(bytes) = sim.poll(*t) {
                if let Some(reply) = b.on_bytes(&bytes, *t) {
                    sim.on_tx(&reply, *t);
                }
            }
        }
    }

    #[test]
    fn bridge_reaches_steady_and_serves_the_simulated_system() {
        let mut t = Instant::now();
        let mut sim = SimBox::new(t);
        let (mut b, h) = Bridge::new(TxMode::Active, t);
        drive(&mut b, &mut sim, &mut t, 10);
        let st = h.snapshot();
        assert_eq!(st.phase, Some(Phase::Steady));
        assert_eq!(st.unit, Some(SIM_UNIT));
        let d = api::system_data(&st, &ApiInfo::default(), t).unwrap();
        assert_eq!(d["aircons"]["ac1"]["info"]["uid"], "abcde");
        let zones = d["aircons"]["ac1"]["zones"].as_object().unwrap();
        assert_eq!(zones.len(), 4);
        assert_eq!(d["aircons"]["ac1"]["zones"]["z01"]["type"], 1);
        assert_eq!(d["aircons"]["ac1"]["zones"]["z03"]["type"], 0);
        assert_eq!(d["aircons"]["ac1"]["info"]["freshAirStatus"], "off");
        // Register 02 is in the dump, so the info block has it (#55).
        let info = &d["aircons"]["ac1"]["info"];
        assert_eq!(info["unitType"], SIM_UNIT_INFO[0]);
        assert_eq!(info["activationCodeStatus"], "noCode");
        assert_eq!(
            (&info["dbFWRevMajor"], &info["dbFWRevMinor"]),
            (&json!(SIM_UNIT_INFO[2]), &json!(SIM_UNIT_INFO[3]))
        );
    }

    #[test]
    fn an_empty_poll_with_nothing_changed_gets_an_empty_get_can() {
        let mut t = Instant::now();
        let mut sim = SimBox::new(t);
        sim.on_tx(&encode("setCAN "), t);
        t += Duration::from_millis(100);
        assert_eq!(sim.poll(t), Some(encode("getCAN 1 ")));
    }

    #[test]
    fn legacy_box_is_driven_over_xml() {
        let mut t = Instant::now();
        let mut sim = SimBox::new_legacy(t);
        let (mut b, h) = Bridge::new(TxMode::Active, t);
        drive(&mut b, &mut sim, &mut t, 5);
        let st = h.snapshot();
        assert!(st.legacy, "switched to the legacy transport");
        assert_eq!(st.phase, Some(Phase::Steady));
        assert_eq!(st.unit, Some(SIM_UNIT));
        let d = api::system_data(&st, &ApiInfo::default(), t).unwrap();
        let ac = &d["aircons"]["ac1"];
        assert_eq!(ac["zones"].as_object().unwrap().len(), 4);
        assert_eq!(ac["info"]["uid"], "abcde");
        assert_eq!(ac["info"]["unitType"], 25);
        assert_eq!(ac["info"]["activationCodeStatus"], "noCode");
        assert_eq!(ac["info"]["freshAirStatus"], "off");
        assert_eq!(ac["zones"]["z01"]["type"], 1);
        assert_eq!(ac["zones"]["z03"]["type"], 0);

        let now = t;
        h.submit(now, |st| {
            api::set_aircon(
                r#"json={"ac1":{"info":{"state":"on","mode":"dry","fan":"autoAA","setTemp":22},"zones":{"z03":{"value":80},"z01":{"setTemp":21}}}}"#,
                st,
                now,
            )
        })
        .unwrap();
        drive(&mut b, &mut sim, &mut t, 5);
        let st = h.snapshot();
        let d = api::system_data(&st, &ApiInfo::default(), t).unwrap();
        let i = &d["aircons"]["ac1"]["info"];
        assert_eq!(
            (
                i["state"].as_str(),
                i["mode"].as_str(),
                i["fan"].as_str(),
                i["setTemp"].as_f64()
            ),
            (Some("on"), Some("dry"), Some("autoAA"), Some(22.0))
        );
        assert_eq!(i["myFanSpeedIsRunning"], true);
        assert_eq!(d["aircons"]["ac1"]["zones"]["z03"]["value"], 80);
        assert_eq!(d["aircons"]["ac1"]["zones"]["z01"]["setTemp"], 21.0);
        // MyFan selected but not switched on: the unit's auto fan.
        assert!(st.app.my_fan_selected);
        assert!(st.pending.is_empty(), "confirmed and reflected");
    }

    #[test]
    fn writes_are_applied_and_reported_back() {
        let mut t = Instant::now();
        let mut sim = SimBox::new(t);
        let (mut b, h) = Bridge::new(TxMode::Active, t);
        drive(&mut b, &mut sim, &mut t, 10);
        let now = t;
        h.submit(now, |st| {
            api::set_aircon(
                r#"json={"ac1":{"info":{"state":"on","mode":"heat"},"zones":{"z03":{"value":80}}}}"#,
                st,
                now,
            )
        })
        .unwrap();
        drive(&mut b, &mut sim, &mut t, 5);
        let d = api::system_data(&h.snapshot(), &ApiInfo::default(), t).unwrap();
        assert_eq!(d["aircons"]["ac1"]["info"]["state"], "on");
        assert_eq!(d["aircons"]["ac1"]["info"]["mode"], "heat");
        assert_eq!(d["aircons"]["ac1"]["zones"]["z03"]["value"], 80);
        assert!(h.snapshot().pending.is_empty(), "confirmed and reflected");
    }

    #[test]
    fn a_wireless_sensor_is_paired_from_the_web_flow() {
        let mut t = Instant::now();
        let mut sim = SimBox::new(t);
        let (mut b, h) = Bridge::new(TxMode::Active, t);
        drive(&mut b, &mut sim, &mut t, 10);
        assert!(h.pairing_confirm(t).unwrap_err().contains("no sensor"));
        h.pairing_start(3, t).unwrap();
        assert_eq!(h.pairing_status(t)["state"], "waiting");
        drive(&mut b, &mut sim, &mut t, 25);
        let s = h.pairing_status(t);
        assert_eq!(
            (s["state"].as_str(), s["sensorUid"].as_str()),
            (Some("found"), Some("01613d"))
        );
        h.pairing_confirm(t).unwrap();
        assert_eq!(h.pairing_status(t)["state"], "attaching");
        drive(&mut b, &mut sim, &mut t, 3);
        let s = h.pairing_status(t);
        assert_eq!(s["state"], "done", "{s}");
        assert_eq!(s["paired"]["3"], "01613d");
        let d = api::system_data(&h.snapshot(), &ApiInfo::default(), t).unwrap();
        assert_eq!(d["aircons"]["ac1"]["zones"]["z03"]["type"], 1);
        assert_eq!(
            h.app().1.paired_sensors.get(&3).map(String::as_str),
            Some("01613d")
        );
    }

    #[test]
    fn legacy_box_refuses_pairing() {
        let mut t = Instant::now();
        let mut sim = SimBox::new_legacy(t);
        let (mut b, h) = Bridge::new(TxMode::Active, t);
        drive(&mut b, &mut sim, &mut t, 5);
        assert!(h.pairing_start(3, t).unwrap_err().contains("XML"));
        assert_eq!(h.pairing_status(t)["available"], false);
    }

    fn filter_reset_clears_the_warning(mut sim: SimBox) {
        let mut t = Instant::now();
        let (mut b, h) = Bridge::new(TxMode::Active, t);
        sim.filter = 1;
        drive(&mut b, &mut sim, &mut t, 10);
        let d = api::system_data(&h.snapshot(), &ApiInfo::default(), t).unwrap();
        assert_eq!(d["aircons"]["ac1"]["info"]["filterCleanStatus"], 1);
        let now = t;
        h.submit(now, |st| {
            api::set_aircon(r#"json={"ac1":{"info":{"filterCleanStatus":0}}}"#, st, now)
        })
        .unwrap();
        drive(&mut b, &mut sim, &mut t, 5);
        assert_eq!(sim.filter, 0);
        let st = h.snapshot();
        let d = api::system_data(&st, &ApiInfo::default(), t).unwrap();
        assert_eq!(d["aircons"]["ac1"]["info"]["filterCleanStatus"], 0);
        assert!(st.pending.is_empty(), "confirmed and reflected");
    }

    #[test]
    fn filter_reset_on_a_register_box() {
        filter_reset_clears_the_warning(SimBox::new(Instant::now()));
    }

    #[test]
    fn filter_reset_on_a_legacy_box() {
        filter_reset_clears_the_warning(SimBox::new_legacy(Instant::now()));
    }

    #[test]
    fn small_reads_get_whole_frames_across_calls() {
        let mut link = SimLink::new();
        // Wait for the first Ping, reading 3 bytes at a time.
        let mut got = Vec::new();
        let start = Instant::now();
        while !got.ends_with(b"</U=db>") {
            assert!(start.elapsed() < Duration::from_secs(3), "{got:?}");
            let mut buf = [0u8; 3];
            match link.read(&mut buf) {
                Ok(n) => got.extend_from_slice(&buf[..n]),
                Err(e) => assert_eq!(e.kind(), io::ErrorKind::TimedOut),
            }
        }
        assert_eq!(got, encode("Ping"));
        assert_eq!(
            link.read(&mut []).unwrap(),
            0,
            "empty buffer consumes nothing"
        );
    }

    #[test]
    fn temperatures_drift_and_the_unit_stays_online() {
        let mut t = Instant::now();
        let mut sim = SimBox::new(t);
        let (mut b, h) = Bridge::new(TxMode::Active, t);
        drive(&mut b, &mut sim, &mut t, 10);
        let now = t;
        h.submit(now, |st| {
            api::set_aircon(
                r#"json={"ac1":{"info":{"state":"on","mode":"cool"}}}"#,
                st,
                now,
            )
        })
        .unwrap();
        let before = api::system_data(&h.snapshot(), &ApiInfo::default(), t).unwrap()["aircons"]
            ["ac1"]["zones"]["z02"]["measuredTemp"]
            .as_f64()
            .unwrap();
        // Well past the 80 s offline window.
        drive(&mut b, &mut sim, &mut t, 200);
        let d = api::system_data(&h.snapshot(), &ApiInfo::default(), t).expect("still online");
        let after = d["aircons"]["ac1"]["zones"]["z02"]["measuredTemp"]
            .as_f64()
            .unwrap();
        assert!(after < before, "cooling towards 22 °C: {before} -> {after}");
    }
}
