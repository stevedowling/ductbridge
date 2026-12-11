//! Legacy XML transport, for control boxes that do not implement the CAN2
//! register channel (they answer `setCAN` with `<request>Unknown</request>`).
//!
//! The box is polled with `getSystemData` and `getZoneData?zone=N`, one
//! command per Ping slot (aa_interop `05-commands.md`). Replies are
//! translated into the same register records the CAN2 transport produces
//! (05 status, 01 zone info, 03 zone state, 04 zone config, 06 firmware,
//! 08 error), so the API layer and the tablet-side features work unchanged.
//! Register writes from the API are turned back into one `setSystemData` /
//! `setZoneData` command per changed field.
//!
//! Reply shapes are from a real box (firmware 6.2, `iZS10.3`), captured with
//! `ductbridge --probe`: system values under `<unitcontrol>` and
//! `<zs103TechSettings>`, each zone's under `<zoneN>`, and `<ack>0</ack>` for
//! a refused request. `airconOnOff`, `mode` and `zoneSetting` are
//! in the spec; `fanSpeed`, `centralDesiredTemp`, `unitControlTempsSetting`,
//! `desiredTemp` and `userPercentSetting` were observed working on a real
//! box. `FAstatus` and `filterCleanWarning=0` (filter reset) are still
//! unverified and logged as such when sent.
//!
//! Pure: no I/O.

use std::collections::{HashMap, VecDeque};

use crate::record::{Record, UNIT_AIRCON};
use crate::registers::{MAX_SET_TEMP, MAX_ZONES, MIN_SET_TEMP};
use crate::session::{RegKey, TaggedWrite};

/// Resends of an unanswered command before it is dropped.
pub const MAX_RETRIES: u8 = 3;
/// Destination byte of records "from the box" (to the tablet).
const DEST_TABLET: u8 = 0x03;

// ---------------------------------------------------------------- parsing

/// Text of the first `<name>…</name>` element.
fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let i = xml.find(&open)? + open.len();
    let j = xml[i..].find(&close)? + i;
    Some(&xml[i..j])
}

fn num(xml: &str, name: &str) -> Option<u8> {
    tag(xml, name)?.trim().parse().ok()
}

/// A temperature element as °C × 2 (the register encoding).
fn temp2(xml: &str, name: &str) -> Option<u8> {
    let t: f32 = tag(xml, name)?.trim().parse().ok()?;
    (0.0..=40.0).contains(&t).then(|| (t * 2.0).round() as u8)
}

/// The `<request>` a reply answers.
pub fn request(xml: &str) -> Option<&str> {
    tag(xml, "request")
}

/// Is this an XML reply from the box?
pub fn is_xml(p: &str) -> bool {
    let p = p.trim_start();
    p.starts_with("<?xml") || p.contains("<request>")
}

/// `<ack>0</ack>`: the box refused the request.
pub fn is_refused(xml: &str) -> bool {
    tag(xml, "ack").is_some_and(|a| a.trim() == "0")
}

/// Unit id from the box's `<mac>`: its last five hex digits (record unit ids
/// are 20 bits). `None` if absent or not hex.
pub fn uid_from_mac(xml: &str) -> Option<u32> {
    let mac = tag(xml, "mac")?.trim();
    let tail = mac.get(mac.len().checked_sub(5)?..)?;
    u32::from_str_radix(tail, 16).ok()
}

/// The zone a `getZoneData` reply describes, and the element's body.
fn zone_element(xml: &str) -> Option<(u8, &str)> {
    let mut from = 0;
    while let Some(i) = xml[from..].find("<zone").map(|i| i + from) {
        let rest = &xml[i + 5..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && rest[digits.len()..].starts_with('>') {
            let n: u8 = digits.parse().ok()?;
            let body = tag(xml, &format!("zone{n}"))?;
            return Some((n, body));
        }
        from = i + 5;
    }
    None
}

fn record(unit: (u8, u32), register: u8, payload: [u8; 7]) -> Record {
    Record {
        unit_type: unit.0,
        dest: DEST_TABLET,
        uid: unit.1,
        register,
        payload,
    }
}

fn prev(mirror: &HashMap<RegKey, Record>, unit: (u8, u32), reg: u8, zone: u8) -> [u8; 7] {
    mirror
        .get(&(unit.0, unit.1, reg, zone))
        .map(|r| r.payload)
        .unwrap_or_default()
}

/// Translate a reply into register records. A missing element keeps the
/// value from `mirror` (the last record of that register).
pub fn parse(xml: &str, unit: (u8, u32), mirror: &HashMap<RegKey, Record>) -> Vec<Record> {
    let mut out = Vec::new();
    match request(xml) {
        Some("getSystemData") | Some("setSystemData") if !is_refused(xml) => {
            if tag(xml, "unitcontrol").is_none() {
                return out;
            }
            // 05 system status.
            let mut s = prev(mirror, unit, 0x05, 0);
            let set = |b: &mut u8, v: Option<u8>| {
                if let Some(v) = v {
                    *b = v;
                }
            };
            set(&mut s[0], num(xml, "airconOnOff").map(|v| v.min(1)));
            set(&mut s[1], num(xml, "mode"));
            set(&mut s[2], num(xml, "fanSpeed"));
            set(&mut s[3], temp2(xml, "centralDesiredTemp"));
            set(&mut s[4], num(xml, "unitControlTempsSetting"));
            set(&mut s[5], num(xml, "FAstatus"));
            set(&mut s[6], num(xml, "systemID"));
            out.push(record(unit, 0x05, s));
            // 02 unit type (byte 0) and activation status (byte 1), as the
            // register transport reports them (aa_interop register 02).
            let ut = num(xml, "zoneStationHasUnitControl");
            let act = num(xml, "activationCodeStatus");
            if ut.is_some() || act.is_some() {
                let mut u = prev(mirror, unit, 0x02, 0);
                if let Some(t) = ut {
                    u[0] = t;
                }
                if let Some(a) = act {
                    u[1] = a;
                }
                out.push(record(unit, 0x02, u));
            }
            // 01 zone info.
            let mut z = prev(mirror, unit, 0x01, 0);
            z[0] = 0x20;
            set(&mut z[1], num(xml, "numberOfZones"));
            // Note the lowercase "o" in the box's tag.
            set(
                &mut z[2],
                num(xml, "numberofConstantZones").map(|v| v.min(3)),
            );
            set(&mut z[3], num(xml, "zsConstantZone1"));
            set(&mut z[4], num(xml, "zsConstantZone2"));
            set(&mut z[5], num(xml, "zsConstantZone3"));
            set(&mut z[6], num(xml, "filterCleanWarning").map(|v| v.min(1)));
            out.push(record(unit, 0x01, z));
            // 06 firmware: CBrev "major.minor".
            if let Some((ma, mi)) = tag(xml, "CBrev").and_then(|r| r.trim().split_once('.')) {
                if let (Ok(ma), Ok(mi)) = (ma.parse(), mi.parse()) {
                    let mut f = prev(mirror, unit, 0x06, 0);
                    f[0] = ma;
                    f[1] = mi;
                    out.push(record(unit, 0x06, f));
                }
            }
            // 08 error: up to five ASCII characters.
            if let Some(code) = tag(xml, "airConErrorCode") {
                let mut e = [0u8; 7];
                for (b, c) in e.iter_mut().zip(code.trim().bytes().take(5)) {
                    *b = c;
                }
                out.push(record(unit, 0x08, e));
            }
        }
        Some("getZoneData") | Some("setZoneData") if !is_refused(xml) => {
            let Some((n, z)) = zone_element(xml) else {
                return out;
            };
            if !(1..=MAX_ZONES).contains(&n) {
                return out;
            }
            // 03 zone state.
            let mut s = prev(mirror, unit, 0x03, n);
            s[0] = n;
            let open = match num(z, "setting") {
                Some(v) => v == 1,
                None => s[1] & 0x80 != 0,
            };
            let percent = num(z, "userPercentSetting")
                .map(|p| p.min(100))
                .unwrap_or(s[1] & 0x7F);
            s[1] = percent | if open { 0x80 } else { 0 };
            if let Some(cc) = num(z, "hasClimateControl") {
                // Sensor type 1 (RF sensor) when the zone has one.
                s[2] = u8::from(cc == 1);
            }
            if let Some(t) = temp2(z, "desiredTemp") {
                s[3] = t;
            }
            if let Some(t) = tag(z, "actualTemp").and_then(|t| t.trim().parse::<f32>().ok()) {
                if (0.0..100.0).contains(&t) {
                    let tenths = (t * 10.0).round() as u32;
                    s[4] = (tenths / 10) as u8;
                    s[5] = (tenths % 10) as u8;
                }
            }
            out.push(record(unit, 0x03, s));
            // 04 zone config.
            let mut c = prev(mirror, unit, 0x04, n);
            c[0] = n;
            if let Some(v) = num(z, "minDamper") {
                c[1] = v.min(100);
            }
            if let Some(v) = num(z, "maxDamper") {
                c[2] = v.min(100);
            }
            if let Some(v) = num(z, "motionCurrentState") {
                c[3] = v;
            }
            // Error flags: bit 0 sensor clash, bit 1 low battery (spec).
            let clash = num(z, "tempSensorClash").map(|v| v == 1);
            let low = num(z, "hasLowBatt").map(|v| v == 1);
            if clash.is_some() || low.is_some() {
                c[5] = u8::from(clash.unwrap_or(c[5] & 1 != 0))
                    | u8::from(low.unwrap_or(c[5] & 2 != 0)) << 1;
            }
            if let Some(v) = num(z, "RFstrength") {
                c[6] = v;
            }
            out.push(record(unit, 0x04, c));
        }
        _ => {}
    }
    out
}

// ---------------------------------------------------------------- writes

/// One command per changed field, merged by `key` (latest value wins).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub key: String,
    pub payload: String,
}

impl Command {
    fn new(key: impl Into<String>, payload: String) -> Self {
        Command {
            key: key.into(),
            payload,
        }
    }

    /// The request name the box echoes in its reply.
    pub fn request(&self) -> &str {
        self.payload.split('?').next().unwrap_or("")
    }

    /// Listed in aa_interop `05-commands.md`, or observed working on a real
    /// box (firmware 6.2: the box applied it and reported the new value).
    /// `FAstatus` (fresh air) and `filterCleanWarning` are still unverified.
    pub fn verified(&self) -> bool {
        [
            // aa_interop spec
            "airconOnOff=",
            "mode=",
            "zoneSetting=",
            // observed on a real box
            "fanSpeed=",
            "centralDesiredTemp=",
            "unitControlTempsSetting=",
            "desiredTemp=",
            "userPercentSetting=",
        ]
        .iter()
        .any(|f| self.payload.contains(f))
    }
}

/// Installer-only settings that must never be sent: they can reconfigure or
/// lock the system.
const FORBIDDEN: [&str; 13] = [
    "numberofzones",
    "numberofconstantzones",
    "constzone",
    "zsconstantzone",
    "activation",
    "logopin",
    "dealerphonenumber",
    "mindamper",
    "maxdamper",
    "setclock",
    "schedule",
    "zonetimer",
    "systemid",
];

/// Is this command refused by policy?
pub fn is_forbidden(payload: &str) -> bool {
    let p = payload.to_ascii_lowercase();
    if !(p.starts_with("setsystemdata?") || p.starts_with("setzonedata?")) {
        // Only the two documented set commands (and polls) are ever sent.
        return !p.starts_with("get");
    }
    !is_damper_limits(&p) && FORBIDDEN.iter().any(|f| p.contains(f))
}

/// Exactly `setzonedata?zone=N&maxdamper=B&mindamper=A` (lowercased),
/// numbers only: the damper limits command, the one installer setting
/// that may be sent (from the logged-in `/ductbridge/setDampers`).
fn is_damper_limits(p: &str) -> bool {
    let Some(rest) = p.strip_prefix("setzonedata?zone=") else {
        return false;
    };
    let num = |s: &str| !s.is_empty() && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit());
    let mut parts = rest.split('&');
    let ok = parts.next().is_some_and(num)
        && parts
            .next()
            .and_then(|s| s.strip_prefix("maxdamper="))
            .is_some_and(num)
        && parts
            .next()
            .and_then(|s| s.strip_prefix("mindamper="))
            .is_some_and(num);
    ok && parts.next().is_none()
}

fn fmt_temp(wire: u8) -> String {
    format!("{:.1}", wire as f32 / 2.0)
}

/// Commands for a register write, compared with the current value.
pub fn commands_for(w: &Record, current: Option<&Record>) -> Result<Vec<Command>, String> {
    let cur = current.map(|r| r.payload);
    let changed = |i: usize, new: u8| cur.is_none_or(|c| c[i] != new);
    let p = w.payload;
    let mut out = Vec::new();
    match w.register {
        0x05 => {
            let sys = |field: &str, v: String| {
                Command::new(format!("sys.{field}"), format!("setSystemData?{field}={v}"))
            };
            if changed(0, p[0]) {
                out.push(sys("airconOnOff", p[0].min(1).to_string()));
            }
            if changed(1, p[1]) {
                out.push(sys("mode", p[1].to_string()));
            }
            if changed(2, p[2]) {
                // MyFan (5) is run by ductbridge; the box never gets it.
                if p[2] == 5 {
                    return Err("fan 5 (MyFan) is never sent to the box".into());
                }
                out.push(sys("fanSpeed", p[2].to_string()));
            }
            if changed(3, p[3]) {
                let t = p[3] as f32 / 2.0;
                if !(MIN_SET_TEMP..=MAX_SET_TEMP).contains(&t) {
                    return Err(format!("set temperature {} out of range", fmt_temp(p[3])));
                }
                out.push(sys("centralDesiredTemp", fmt_temp(p[3])));
            }
            if changed(4, p[4]) {
                out.push(sys("unitControlTempsSetting", p[4].to_string()));
            }
            if changed(5, p[5]) {
                out.push(sys("FAstatus", p[5].to_string()));
            }
        }
        0x03 => {
            let n = p[0];
            if !(1..=MAX_ZONES).contains(&n) {
                return Err(format!("zone {n} out of range"));
            }
            let zone = |field: &str, v: String| {
                Command::new(
                    format!("zone{n}.{field}"),
                    format!("setZoneData?zone={n}&{field}={v}"),
                )
            };
            let open = p[1] & 0x80 != 0;
            let percent = p[1] & 0x7F;
            if cur.is_none_or(|c| (c[1] & 0x80 != 0) != open) {
                out.push(zone("zoneSetting", u8::from(open).to_string()));
            }
            if cur.is_none_or(|c| c[1] & 0x7F != percent) {
                if percent > 100 {
                    return Err(format!("zone {n} percent {percent} out of range"));
                }
                out.push(zone("userPercentSetting", percent.to_string()));
            }
            // A zone without a sensor reports setpoint 0; leave it alone.
            if changed(3, p[3]) && p[3] > 0 {
                out.push(zone("desiredTemp", fmt_temp(p[3])));
            }
        }
        // Filter reset only: the zone configuration bytes are installer
        // settings and never sent. A real box (firmware 6.2) accepted this
        // field (`<ack>1`) and refused a made-up one (`<ack>0`); whether it
        // clears an active warning is unverified.
        0x01 => {
            if p[6] != 0 {
                return Err("only a filter reset (filter flag 0) can be sent".into());
            }
            out.push(Command::new(
                "sys.filterCleanWarning",
                "setSystemData?filterCleanWarning=0".into(),
            ));
        }
        // Damper limits (logged-in `/ductbridge/setDampers` only): one
        // command with both values, as in aa_interop `05-commands.md`.
        // Unverified on hardware. The other bytes are never sent.
        0x04 => {
            let n = p[0];
            if !(1..=MAX_ZONES).contains(&n) {
                return Err(format!("zone {n} out of range"));
            }
            if p[1] > p[2] || p[2] > 100 {
                return Err(format!(
                    "zone {n} damper limits {}–{} out of range",
                    p[1], p[2]
                ));
            }
            // Always sent, even when it matches the last report: the plan
            // already skips real no-ops, and this one may undo a queued
            // change (same key, so it replaces it).
            out.push(Command::new(
                format!("zone{n}.dampers"),
                format!("setZoneData?zone={n}&maxDamper={}&minDamper={}", p[2], p[1]),
            ));
        }
        r => return Err(format!("register {r:02x} has no legacy command")),
    }
    for c in &out {
        if is_forbidden(&c.payload) {
            return Err(format!("{} is not allowed", c.payload));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------- the channel

struct Queued {
    cmd: Command,
    /// Writes waiting on this command (ids into `writes`).
    writes: Vec<u64>,
}

struct InFlight {
    queued: Queued,
    retries: u8,
}

/// What happened to submitted writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Confirmed(Vec<TaggedWrite>),
    Dropped(Vec<TaggedWrite>),
    /// A command was sent (for logging).
    Sent(Command),
    /// Something to log about the box's behaviour; `warn` for surprises.
    Note {
        warn: bool,
        msg: String,
    },
    /// The box refused fan speed 4 (the unit's automatic fan).
    AutoFanUnsupported,
}

/// Poll cycle, command queue and confirmation tracking for one session.
pub struct Channel {
    unit: (u8, u32),
    zones: u8,
    /// Next poll: 0 = getSystemData, N = getZoneData?zone=N.
    next_poll: u8,
    queue: VecDeque<Queued>,
    in_flight: Option<InFlight>,
    /// Submitted writes still waiting on commands: id → (write, commands left).
    writes: HashMap<u64, (TaggedWrite, usize)>,
    next_id: u64,
    pub outcomes: Vec<Outcome>,
}

impl Channel {
    /// `unit` is the synthetic unit the records are reported under.
    pub fn new(unit: (u8, u32)) -> Self {
        Channel {
            unit,
            zones: 0,
            next_poll: 0,
            queue: VecDeque::new(),
            in_flight: None,
            writes: HashMap::new(),
            next_id: 0,
            outcomes: Vec::new(),
        }
    }

    pub fn unit(&self) -> (u8, u32) {
        self.unit
    }

    /// Report later records under `unit` (the box's `<mac>` arrived after a
    /// provisional start). Queued commands do not depend on it.
    pub fn set_unit(&mut self, unit: (u8, u32)) {
        self.unit = unit;
    }

    /// Queue a register write as commands. `current` is the box's last
    /// reported value of that register.
    pub fn submit(&mut self, w: TaggedWrite, current: Option<&Record>) {
        let cmds = match commands_for(&w.record, current) {
            Ok(c) => c,
            Err(_) => {
                self.outcomes.push(Outcome::Dropped(vec![w]));
                return;
            }
        };
        if cmds.is_empty() {
            self.outcomes.push(Outcome::Confirmed(vec![w]));
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.writes.insert(id, (w, cmds.len()));
        for cmd in cmds {
            if let Some(q) = self.queue.iter_mut().find(|q| q.cmd.key == cmd.key) {
                q.cmd = cmd;
                q.writes.push(id);
            } else {
                self.queue.push_back(Queued {
                    cmd,
                    writes: vec![id],
                });
            }
        }
    }

    /// Writes not yet confirmed, for carrying over to a new session.
    pub fn take_pending_writes(&mut self) -> Vec<TaggedWrite> {
        self.queue.clear();
        self.in_flight = None;
        self.writes.drain().map(|(_, (w, _))| w).collect()
    }

    fn settle(&mut self, ids: &[u64], ok: bool) {
        let mut done = Vec::new();
        let mut failed = Vec::new();
        for id in ids {
            if ok {
                if let Some((_, left)) = self.writes.get_mut(id) {
                    *left -= 1;
                    if *left == 0 {
                        done.push(self.writes.remove(id).unwrap().0);
                    }
                }
            } else if let Some((w, _)) = self.writes.remove(id) {
                failed.push(w);
            }
        }
        if !done.is_empty() {
            self.outcomes.push(Outcome::Confirmed(done));
        }
        if !failed.is_empty() {
            self.outcomes.push(Outcome::Dropped(failed));
        }
    }

    /// The payload for this Ping slot.
    pub fn on_ping(&mut self) -> String {
        if let Some(inf) = self.in_flight.as_mut() {
            if inf.retries < MAX_RETRIES {
                inf.retries += 1;
                return inf.queued.cmd.payload.clone();
            }
            let inf = self.in_flight.take().unwrap();
            self.settle(&inf.queued.writes, false);
        }
        if let Some(q) = self.queue.pop_front() {
            let payload = q.cmd.payload.clone();
            self.outcomes.push(Outcome::Sent(q.cmd.clone()));
            self.in_flight = Some(InFlight {
                queued: q,
                retries: 0,
            });
            return payload;
        }
        // System, then each zone up to numberOfZones, then again. Zones
        // are only polled once the system reply has said how many exist.
        let n = self.next_poll;
        if n == 0 || n > self.zones {
            self.next_poll = 1;
            "getSystemData".to_string()
        } else {
            self.next_poll = if n >= self.zones { 0 } else { n + 1 };
            format!("getZoneData?zone={n}")
        }
    }

    /// Handle a reply. Returns the records it carries.
    pub fn on_reply(&mut self, xml: &str, mirror: &HashMap<RegKey, Record>) -> Vec<Record> {
        let req = request(xml).unwrap_or("");
        if let Some(inf) = &self.in_flight {
            if inf.queued.cmd.request() == req || req == "Unknown" {
                let inf = self.in_flight.take().unwrap();
                // Auto fan: a box whose unit has none refuses fan speed 4.
                if inf.queued.cmd.payload == "setSystemData?fanSpeed=4" {
                    let got = tag(xml, "fanSpeed").map(str::trim);
                    if is_refused(xml) || got.is_some_and(|f| f != "4") {
                        self.outcomes.push(Outcome::Note {
                            warn: true,
                            msg: format!(
                                "box did not take fanSpeed=4 (auto fan): {}",
                                got.map_or("refused".to_string(), |f| format!("reports {f}"))
                            ),
                        });
                        self.outcomes.push(Outcome::AutoFanUnsupported);
                    }
                }
                self.settle(&inf.queued.writes, !is_refused(xml));
            }
        }
        let recs = parse(xml, self.unit, mirror);
        if let Some(z) = recs.iter().find(|r| r.register == 0x01) {
            self.zones = z.payload[1].min(MAX_ZONES);
            // System data in hand (e.g. from negotiation): zones next.
            if self.next_poll == 0 {
                self.next_poll = 1;
            }
        }
        recs
    }
}

/// The unit the records of a legacy box are reported under, and the box's
/// `<mac>` as received (surrounding whitespace removed, case and leading
/// digits kept): the original tablet reported it unchanged as `system.mid`
/// and `info.uid` (issue 62). The unit id is its last five hex digits.
/// `None` without a usable `<mac>`; a `<mac>` that is not 5–32 hex digits
/// gives the unit but is not passed on to clients.
pub fn unit_for(xml: &str) -> Option<((u8, u32), Option<String>)> {
    let u = uid_from_mac(xml).filter(|&u| u != 0)?;
    let mac = tag(xml, "mac")
        .map(str::trim)
        .filter(|m| (5..=32).contains(&m.len()) && m.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_string);
    Some(((UNIT_AIRCON, u), mac))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::registers::{SystemStatus, ZoneConfig, ZoneInfo, ZoneState};
    use crate::session::key_of;

    /// Replies of a real box (firmware 6.2), from `ductbridge --probe`,
    /// identifiers replaced by placeholders.
    pub(crate) const SYSTEM: &str = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" ?><iZS10.3><request>getSystemData</request>"#,
        "<mac>0000000abcde</mac><authenticated>1</authenticated><system><type>14</type>",
        "<AppStore>MyAir4</AppStore><name>NAME</name><MyAppRev>8.0</MyAppRev><CBrev>6.2</CBrev>",
        "<zoneStationHasUnitControl>25</zoneStationHasUnitControl><dhcp>1</dhcp>",
        "<ip>0.0.0.0</ip><netmask>0.0.0.0</netmask><gateway>0.0.0.0</gateway><unitcontrol>",
        "<airconOnOff>0</airconOnOff><fanSpeed>1</fanSpeed><mode>1</mode>",
        "<unitControlTempsSetting>6</unitControlTempsSetting><centralActualTemp>0.0</centralActualTemp>",
        "<centralDesiredTemp>20.0</centralDesiredTemp><airConErrorCode></airConErrorCode>",
        "<activationCodeStatus>0</activationCodeStatus><numberOfZones>8</numberOfZones>",
        "<maxUserTemp>32.0</maxUserTemp><minUserTemp>16.0</minUserTemp>",
        "<availableSchedules>5</availableSchedules><filterCleanWarning>0</filterCleanWarning>",
        "</unitcontrol><zs103TechSettings><numberofConstantZones>1</numberofConstantZones>",
        "<zsConstantZone1>8</zsConstantZone1><zsConstantZone2>0</zsConstantZone2>",
        "<zsConstantZone3>0</zsConstantZone3><logoPIN>0000</logoPIN>",
        "<dealerPhoneNumber>0000000000</dealerPhoneNumber><returnAirOffset>0.0</returnAirOffset>",
        "<ACinfo>1</ACinfo><systemID>0</systemID><tempSensorNotConfigured>0</tempSensorNotConfigured>",
        "<FAstatus>0</FAstatus><wifiStatus>0</wifiStatus><my3Gstatus>0</my3Gstatus>",
        "<chucklesStatus>0</chucklesStatus></zs103TechSettings></system></iZS10.3>"
    );

    pub(crate) fn zone(n: u8, setting: u8, desired: &str, actual: &str, rf: u8) -> String {
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" ?><iZS10.3><request>getZoneData</request>"#,
                "<mac>0000000abcde</mac><authenticated>1</authenticated><zone{n}><name>NAME</name>",
                "<setting>{s}</setting><userPercentSetting>100</userPercentSetting>",
                "<maxDamper>100</maxDamper><minDamper>0</minDamper><userPercentAvail>1</userPercentAvail>",
                "<actualTemp>{a}</actualTemp><desiredTemp>{d}</desiredTemp><RFstrength>{rf}</RFstrength>",
                "<hasLowBatt>0</hasLowBatt><hasClimateControl>1</hasClimateControl>",
                "<tempSensorClash>0</tempSensorClash><motionCurrentState>0</motionCurrentState>",
                "</zone{n}></iZS10.3>"
            ),
            n = n,
            s = setting,
            a = actual,
            d = desired,
            rf = rf
        )
    }

    pub(crate) const REFUSED: &str = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" ?><iZS10.3><request>getZoneData</request>"#,
        "<mac>0000000abcde</mac><ack>0</ack><authenticated>1</authenticated></iZS10.3>"
    );

    const UNIT: (u8, u32) = (UNIT_AIRCON, 0xabcde);

    fn mirror_of(recs: &[Record]) -> HashMap<RegKey, Record> {
        recs.iter().map(|r| (key_of(r), *r)).collect()
    }

    #[test]
    fn mac_is_kept_as_received_for_clients() {
        let with =
            |mac: &str| unit_for(&format!("<request>getSystemData</request><mac>{mac}</mac>"));
        // Exactly as received: case and leading digits kept.
        assert_eq!(
            with("00AA00ABCDE"),
            Some((UNIT, Some("00AA00ABCDE".into())))
        );
        assert_eq!(with("abcde"), Some((UNIT, Some("abcde".into()))));
        // Whitespace around it is dropped; the id and the string agree.
        assert_eq!(
            with(" 0000000abcde\n"),
            Some((UNIT, Some("0000000abcde".into())))
        );
        // No usable unit id.
        for bad in ["", "abc", "0000000xyzzy", "0000000000000"] {
            assert_eq!(with(bad), None, "{bad:?}");
        }
        assert_eq!(unit_for("<request>getSystemData</request>"), None);
        // Hex but not a plausible id (too long): the unit, nothing for clients.
        assert_eq!(
            with(&format!("{}abcde", "0".repeat(28))),
            Some((UNIT, None))
        );
    }

    #[test]
    fn system_reply_becomes_registers() {
        assert_eq!(unit_for(SYSTEM), Some((UNIT, Some("0000000abcde".into()))));
        let recs = parse(SYSTEM, UNIT, &HashMap::new());
        let get = |reg| recs.iter().find(|r| r.register == reg).unwrap();
        let s = SystemStatus::decode(get(0x05)).unwrap();
        assert!(!s.on);
        assert_eq!(s.mode as u8, 1);
        assert_eq!(s.fan as u8, 1);
        assert_eq!(s.set_temp, 20.0);
        assert_eq!(s.my_zone, 6);
        assert_eq!(s.fresh_air, 0);
        let i = ZoneInfo::decode(get(0x01)).unwrap();
        assert_eq!(
            (i.zones, i.constant_count, i.constant_zones),
            (8, 1, [8, 0, 0])
        );
        assert!(!i.filter_clean);
        assert_eq!(&get(0x06).payload[..2], &[6, 2]);
        assert_eq!(get(0x08).payload, [0; 7]);
        assert!(recs.iter().all(|r| r.dest == 0x03 && r.uid == 0xabcde));
    }

    #[test]
    fn zone_reply_becomes_registers() {
        let recs = parse(&zone(6, 1, "23.0", "25.5", 48), UNIT, &HashMap::new());
        let s = ZoneState::decode(&recs[0]).unwrap();
        assert_eq!((s.zone, s.open, s.percent), (6, true, 100));
        assert_eq!(s.set_temp, 23.0);
        assert_eq!(s.measured_temp, Some(25.5));
        assert!(s.sensor_type > 0);
        let c = ZoneConfig::decode(&recs[1]).unwrap();
        assert_eq!((c.min_damper, c.max_damper, c.rssi), (0, 100, 48));
        // Closed, other values.
        let recs = parse(&zone(5, 0, "24.0", "25.0", 8), UNIT, &HashMap::new());
        let s = ZoneState::decode(&recs[0]).unwrap();
        assert!(!s.open);
        assert_eq!(s.measured_temp, Some(25.0));
    }

    #[test]
    fn refused_and_unknown_replies_give_nothing() {
        assert!(is_refused(REFUSED));
        assert!(parse(REFUSED, UNIT, &HashMap::new()).is_empty());
        assert!(parse("<request>getClock</request>", UNIT, &HashMap::new()).is_empty());
        assert!(!is_refused(SYSTEM));
    }

    #[test]
    fn missing_tags_keep_previous_values() {
        let m = mirror_of(&parse(SYSTEM, UNIT, &HashMap::new()));
        let partial =
            "<request>setSystemData</request><unitcontrol><fanSpeed>3</fanSpeed></unitcontrol>";
        let recs = parse(partial, UNIT, &m);
        let s = SystemStatus::decode(&recs[0]).unwrap();
        assert_eq!(s.fan as u8, 3);
        assert_eq!((s.mode as u8, s.set_temp, s.my_zone), (1, 20.0, 6));
    }

    fn status(p: [u8; 7]) -> Record {
        Record {
            unit_type: UNIT_AIRCON,
            dest: 0x01,
            uid: 0xabcde,
            register: 0x05,
            payload: p,
        }
    }

    #[test]
    fn status_write_becomes_one_command_per_changed_field() {
        let cur = parse(SYSTEM, UNIT, &HashMap::new())[0];
        // on, heat, fan 3, 22.5 °C, MyZone 2, fresh air on.
        let w = status([1, 2, 3, 45, 2, 2, 0]);
        let c: Vec<String> = commands_for(&w, Some(&cur))
            .unwrap()
            .into_iter()
            .map(|c| c.payload)
            .collect();
        assert_eq!(
            c,
            [
                "setSystemData?airconOnOff=1",
                "setSystemData?mode=2",
                "setSystemData?fanSpeed=3",
                "setSystemData?centralDesiredTemp=22.5",
                "setSystemData?unitControlTempsSetting=2",
                "setSystemData?FAstatus=2",
            ]
        );
        // Unchanged: nothing.
        let same = status(cur.payload);
        assert!(commands_for(&same, Some(&cur)).unwrap().is_empty());
        // Only the setpoint.
        let mut p = cur.payload;
        p[3] = 48;
        let c = commands_for(&status(p), Some(&cur)).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].payload, "setSystemData?centralDesiredTemp=24.0");
        assert!(c[0].verified());
        // Fresh air has not been seen working on a real box yet.
        let mut p = cur.payload;
        p[5] = 2;
        let c = commands_for(&status(p), Some(&cur)).unwrap();
        assert_eq!(c[0].payload, "setSystemData?FAstatus=2");
        assert!(!c[0].verified());
    }

    #[test]
    fn filter_reset_becomes_filter_clean_warning_0() {
        let w = Record {
            unit_type: 0x07,
            dest: crate::record::DEST_CB,
            uid: 0xabcde,
            register: 0x01,
            payload: [0x11, 4, 1, 1, 0, 0, 0],
        };
        let c = commands_for(&w, None).unwrap();
        assert_eq!(c.len(), 1, "zone configuration bytes are never sent");
        assert_eq!(c[0].payload, "setSystemData?filterCleanWarning=0");
        assert!(!c[0].verified(), "logged as unverified");
        let mut set = w;
        set.payload[6] = 1;
        assert!(commands_for(&set, None).is_err());
    }

    #[test]
    fn zone_write_becomes_commands() {
        let cur = parse(&zone(3, 0, "22.0", "26.2", 20), UNIT, &HashMap::new())[0];
        let mut p = cur.payload;
        p[1] = 0x80 | 60; // open, 60 %
        p[3] = 47; // 23.5 °C
        let w = Record {
            dest: 0x01,
            payload: [p[0], p[1], 0, p[3], 0, 0, 0],
            ..cur
        };
        let c: Vec<String> = commands_for(&w, Some(&cur))
            .unwrap()
            .into_iter()
            .map(|c| c.payload)
            .collect();
        assert_eq!(
            c,
            [
                "setZoneData?zone=3&zoneSetting=1",
                "setZoneData?zone=3&userPercentSetting=60",
                "setZoneData?zone=3&desiredTemp=23.5",
            ]
        );
    }

    #[test]
    fn forbidden_commands_are_refused() {
        for p in [
            "setSystemData?numberOfZones=4",
            "setSystemData?numberofConstantZones=2",
            "setSystemData?zsConstantZone1=3",
            "setSystemData?activationCode=1234",
            "setSystemData?activationCodeStatus=1",
            "setActivation?code=1",
            "setSystemData?logoPIN=1111",
            "setSystemData?dealerPhoneNumber=1",
            "setZoneData?zone=1&minDamper=10",
            "setZoneData?zone=1&maxDamper=90",
            "setClock?hours=1",
            "setScheduleData?schedule=1",
            "setSystemData?systemID=3",
        ] {
            assert!(is_forbidden(p), "{p}");
        }
        for p in [
            "setSystemData?mode=1",
            "setZoneData?zone=1&zoneSetting=1",
            "getSystemData",
            "getZoneData?zone=2",
        ] {
            assert!(!is_forbidden(p), "{p}");
        }
        // Registers without a legacy command are rejected, not guessed.
        let w = Record {
            register: 0x0a,
            ..status([1, 0, 0, 0, 0, 0, 0])
        };
        assert!(commands_for(&w, None).is_err());
        // Out-of-range setpoint.
        assert!(commands_for(&status([1, 1, 1, 20, 0, 0, 0]), None).is_err());
    }

    #[test]
    fn damper_limits_are_one_command_and_the_only_damper_shape_allowed() {
        let cur = parse(&zone(2, 1, "22.0", "26.2", 20), UNIT, &HashMap::new())[1];
        assert_eq!(cur.register, 0x04);
        let w = |min: u8, max: u8| Record {
            dest: 0x01,
            payload: [2, min, max, 0, 0, 0, 0],
            ..cur
        };
        let c = commands_for(&w(10, 90), Some(&cur)).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].payload, "setZoneData?zone=2&maxDamper=90&minDamper=10");
        assert!(!c[0].verified(), "logged as unverified");
        // Same as reported: still sent (it may undo a queued change).
        let same = Record { dest: 0x01, ..cur };
        assert_eq!(commands_for(&same, Some(&cur)).unwrap().len(), 1);
        // Min above max, max above 100: refused.
        assert!(commands_for(&w(60, 50), Some(&cur)).is_err());
        assert!(commands_for(&w(0, 105), Some(&cur)).is_err());
        // Only that exact shape gets past the installer-settings policy.
        assert!(!is_forbidden(
            "setZoneData?zone=10&maxDamper=100&minDamper=0"
        ));
        for p in [
            "setZoneData?zone=2&minDamper=10&maxDamper=90",
            "setZoneData?zone=2&maxDamper=90&minDamper=10&numberOfZones=4",
            "setZoneData?zone=2&maxDamper=90&minDamper=x",
            "setSystemData?zone=2&maxDamper=90&minDamper=10",
        ] {
            assert!(is_forbidden(p), "{p}");
        }
    }

    fn tw(r: Record, tag: u64) -> TaggedWrite {
        TaggedWrite { record: r, tag }
    }

    #[test]
    fn channel_polls_system_then_each_zone() {
        let mut ch = Channel::new(UNIT);
        assert_eq!(ch.on_ping(), "getSystemData");
        ch.on_reply(SYSTEM, &HashMap::new());
        let polls: Vec<String> = (0..10).map(|_| ch.on_ping()).collect();
        assert_eq!(polls[0], "getZoneData?zone=1");
        assert_eq!(polls[7], "getZoneData?zone=8");
        assert_eq!(polls[8], "getSystemData");
        assert_eq!(polls[9], "getZoneData?zone=1");
    }

    #[test]
    fn writes_are_confirmed_merged_retried_and_dropped() {
        let mut ch = Channel::new(UNIT);
        let m = mirror_of(&parse(SYSTEM, UNIT, &HashMap::new()));
        let cur = m.get(&(UNIT_AIRCON, 0xabcde, 0x05, 0)).copied().unwrap();
        // Two submissions for the fan: merged, latest value sent once.
        let mut p = cur.payload;
        p[2] = 2;
        ch.submit(tw(status(p), 1), Some(&cur));
        p[2] = 3;
        ch.submit(tw(status(p), 2), Some(&cur));
        assert_eq!(ch.on_ping(), "setSystemData?fanSpeed=3");
        let reply =
            "<request>setSystemData</request><unitcontrol><fanSpeed>3</fanSpeed></unitcontrol>";
        let recs = ch.on_reply(reply, &m);
        assert_eq!(recs[0].payload[2], 3);
        let confirmed: Vec<u64> = ch
            .outcomes
            .iter()
            .filter_map(|o| match o {
                Outcome::Confirmed(v) => Some(v.iter().map(|w| w.tag)),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(confirmed.len(), 2);
        // Back to polling.
        assert!(ch.on_ping().starts_with("get"));

        // Refused: dropped at once.
        ch.outcomes.clear();
        let mut p = cur.payload;
        p[1] = 2;
        ch.submit(tw(status(p), 3), Some(&cur));
        assert_eq!(ch.on_ping(), "setSystemData?mode=2");
        ch.on_reply("<request>setSystemData</request><ack>0</ack>", &m);
        assert!(matches!(ch.outcomes.last(), Some(Outcome::Dropped(v)) if v[0].tag == 3));

        // Unanswered: resent MAX_RETRIES times, then dropped.
        ch.outcomes.clear();
        p[1] = 3;
        ch.submit(tw(status(p), 4), Some(&cur));
        for _ in 0..=MAX_RETRIES {
            assert_eq!(ch.on_ping(), "setSystemData?mode=3");
        }
        assert!(ch.on_ping().starts_with("get"));
        assert!(ch
            .outcomes
            .iter()
            .any(|o| matches!(o, Outcome::Dropped(v) if v[0].tag == 4)));

        // A write that changes nothing is confirmed without a command.
        ch.outcomes.clear();
        ch.submit(tw(status(cur.payload), 5), Some(&cur));
        assert!(matches!(&ch.outcomes[0], Outcome::Confirmed(v) if v[0].tag == 5));
        // A multi-field write is confirmed only when all its commands are.
        ch.outcomes.clear();
        let mut p = cur.payload;
        p[0] = 1;
        p[2] = 4;
        ch.submit(tw(status(p), 6), Some(&cur));
        assert_eq!(ch.on_ping(), "setSystemData?airconOnOff=1");
        ch.on_reply("<request>setSystemData</request>", &m);
        assert!(!ch
            .outcomes
            .iter()
            .any(|o| matches!(o, Outcome::Confirmed(_))));
        assert_eq!(ch.on_ping(), "setSystemData?fanSpeed=4");
        ch.on_reply("<request>setSystemData</request>", &m);
        assert!(ch
            .outcomes
            .iter()
            .any(|o| matches!(o, Outcome::Confirmed(v) if v[0].tag == 6)));
    }

    #[test]
    fn unit_type_comes_from_the_system_reply() {
        let recs = parse(SYSTEM, UNIT, &HashMap::new());
        let u = recs.iter().find(|r| r.register == 0x02).unwrap();
        assert_eq!((u.payload[0], u.payload[1]), (25, 0));
    }

    #[test]
    fn dry_becomes_a_command_and_fan_5_is_never_sent() {
        let cur = parse(SYSTEM, UNIT, &HashMap::new())[0];
        let mut p = cur.payload;
        p[1] = 5; // dry
        let c: Vec<String> = commands_for(&status(p), Some(&cur))
            .unwrap()
            .into_iter()
            .map(|c| c.payload)
            .collect();
        assert_eq!(c, ["setSystemData?mode=5"]);
        p[2] = 5; // MyFan is run by ductbridge, never sent
        assert!(commands_for(&status(p), Some(&cur)).is_err());
        // A box reporting fan 5 reads back as autoAA (display only).
        let xml = SYSTEM
            .replace("<mode>1</mode>", "<mode>5</mode>")
            .replace("<fanSpeed>1</fanSpeed>", "<fanSpeed>5</fanSpeed>");
        let s = SystemStatus::decode(&parse(&xml, UNIT, &HashMap::new())[0]).unwrap();
        assert_eq!((s.mode as u8, s.fan as u8), (5, 5));
    }

    #[test]
    fn a_box_refusing_auto_fan_is_detected() {
        let m = mirror_of(&parse(SYSTEM, UNIT, &HashMap::new()));
        let cur = *m.get(&(UNIT_AIRCON, 0xabcde, 0x05, 0)).unwrap();
        let mut p = cur.payload;
        p[2] = 4;
        for (reply, unsupported) in [
            (
                "<request>setSystemData</request><unitcontrol><fanSpeed>4</fanSpeed></unitcontrol>",
                false,
            ),
            (
                "<request>setSystemData</request><unitcontrol><fanSpeed>3</fanSpeed></unitcontrol>",
                true,
            ),
            ("<request>setSystemData</request><ack>0</ack>", true),
        ] {
            let mut ch = Channel::new(UNIT);
            ch.submit(tw(status(p), 1), Some(&cur));
            assert_eq!(ch.on_ping(), "setSystemData?fanSpeed=4");
            ch.on_reply(reply, &m);
            assert_eq!(
                ch.outcomes.contains(&Outcome::AutoFanUnsupported),
                unsupported,
                "{reply}: {:?}",
                ch.outcomes
            );
        }
    }

    #[test]
    fn temperatures_have_one_decimal() {
        assert_eq!(fmt_temp(48), "24.0");
        assert_eq!(fmt_temp(45), "22.5");
        assert_eq!(fmt_temp(64), "32.0");
    }
}
