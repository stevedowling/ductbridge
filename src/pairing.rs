//! Wireless sensor pairing (register 12), for register (CAN2) boxes only.
//! Experimental: follows the aa_interop spec (`04-registers.md` register
//! 12, `07-flows.md` 7.1) and has not run on hardware yet.
//!
//! The box tells only the wall tablet when a sensor asks to pair, so phone
//! apps cannot pair; the web app drives it instead:
//!
//! 1. [`start`]: pair zone N → [`Pairing::Waiting`] (up to [`WAIT`]).
//! 2. The user presses the sensor's pair button; the box sends register 12
//!    with the pair bit and the sensor uid → [`Pairing::Found`].
//! 3. The user confirms ([`attach_write`], sent through `Handle::submit`)
//!    → [`Pairing::Attaching`].
//! 4. The zone's register 03 reports a sensor and a temperature →
//!    [`Pairing::Done`], and the uid is remembered per zone
//!    (`AppState::paired_sensors`).
//!
//! ductbridge never writes a zero uid: the spec reads `000000` as "pair by
//! zone, the box fills in the uid", other notes as "detach", so it could
//! detach a working sensor. Nor does it clear the sensor from other zones
//! (it only knows the pairings it made).

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::bridge::{BusState, TxMode};
use crate::record::Record;
use crate::registers::{sensor_attach, SensorPairing, ZoneState};
use crate::session::Phase;

/// How long each step waits: for the sensor's request, for the user's
/// confirmation, and for the zone to report the sensor.
pub const WAIT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Pairing {
    #[default]
    Idle,
    Waiting {
        zone: u8,
        since: Instant,
    },
    Found {
        zone: u8,
        sensor: u32,
        rev: u8,
        since: Instant,
    },
    Attaching {
        zone: u8,
        sensor: u32,
        rev: u8,
        since: Instant,
    },
    Done {
        zone: u8,
        sensor: u32,
    },
    Failed {
        zone: u8,
        reason: String,
    },
}

/// Sensor uid as six lowercase hex digits, as in the records.
pub fn uid_hex(sensor: u32) -> String {
    format!("{sensor:06x}")
}

impl Pairing {
    /// A record from the box. Returns `(zone, sensor)` once a pairing is
    /// confirmed by the zone's report.
    pub fn observe(
        &mut self,
        r: &Record,
        unit: Option<(u8, u32)>,
        now: Instant,
    ) -> Option<(u8, u32)> {
        self.expire(now);
        if unit != Some((r.unit_type, r.uid)) {
            return None;
        }
        match *self {
            Pairing::Waiting { zone, .. } => {
                let p = SensorPairing::decode(r).filter(SensorPairing::is_request)?;
                crate::log_info!(
                    "sensor pairing: sensor {} (rev {}) asks to pair; waiting for confirmation to attach it to zone {zone}",
                    uid_hex(p.sensor),
                    p.major_rev
                );
                *self = Pairing::Found {
                    zone,
                    sensor: p.sensor,
                    rev: p.major_rev,
                    since: now,
                };
                None
            }
            Pairing::Attaching { zone, sensor, .. } => {
                if r.register != ZoneState::REG || r.payload[0] != zone {
                    return None;
                }
                let z = ZoneState::decode(r).ok()?;
                if z.sensor_type == 0 || z.measured_temp.is_none() {
                    return None;
                }
                crate::log_info!(
                    "sensor pairing: zone {zone} now reports a sensor ({} °C); sensor {} paired (experimental, unverified on hardware)",
                    z.measured_temp.unwrap_or_default(),
                    uid_hex(sensor)
                );
                *self = Pairing::Done { zone, sensor };
                Some((zone, sensor))
            }
            _ => None,
        }
    }

    /// Time out a step that has waited longer than [`WAIT`].
    pub fn expire(&mut self, now: Instant) {
        let (zone, since, reason) = match *self {
            Pairing::Waiting { zone, since } => (
                zone,
                since,
                "no sensor asked to pair (press its pair button)",
            ),
            Pairing::Found { zone, since, .. } => (zone, since, "not confirmed in time"),
            Pairing::Attaching { zone, since, .. } => (
                zone,
                since,
                "the control box did not report a sensor on the zone after the attach",
            ),
            _ => return,
        };
        if now.saturating_duration_since(since) >= WAIT {
            crate::log_warn!("sensor pairing: zone {zone}: {reason}");
            *self = Pairing::Failed {
                zone,
                reason: reason.into(),
            };
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Pairing::Idle => json!({"state": "idle"}),
            Pairing::Waiting { zone, .. } => json!({"state": "waiting", "zone": zone}),
            Pairing::Found {
                zone, sensor, rev, ..
            } => {
                json!({"state": "found", "zone": zone, "sensorUid": uid_hex(*sensor), "sensorMajorRev": rev})
            }
            Pairing::Attaching {
                zone, sensor, rev, ..
            } => {
                json!({"state": "attaching", "zone": zone, "sensorUid": uid_hex(*sensor), "sensorMajorRev": rev})
            }
            Pairing::Done { zone, sensor } => {
                json!({"state": "done", "zone": zone, "sensorUid": uid_hex(*sensor)})
            }
            Pairing::Failed { zone, reason } => {
                json!({"state": "failed", "zone": zone, "reason": reason})
            }
        }
    }
}

/// Why pairing cannot be used now, if it cannot.
pub fn unavailable(st: &BusState) -> Option<&'static str> {
    if st.legacy {
        Some("this control box (older, XML type) offers no sensor pairing to ductbridge")
    } else if st.mode == TxMode::ListenOnly {
        Some("ductbridge is in listen-only mode")
    } else if st.phase != Some(Phase::Steady) || st.unit.is_none() {
        Some("not connected to the control box yet")
    } else {
        None
    }
}

/// Start pairing a sensor to `zone`.
pub fn start(st: &mut BusState, zone: u8, now: Instant) -> Result<(), String> {
    if let Some(why) = unavailable(st) {
        return Err(why.into());
    }
    let (t, u) = st.unit.expect("checked");
    if !st.registers.contains_key(&(t, u, ZoneState::REG, zone)) {
        return Err(format!("the control box reports no zone {zone}"));
    }
    crate::log_info!(
        "sensor pairing: waiting for a sensor to pair with zone {zone} (experimental, unverified on hardware)"
    );
    st.pairing = Pairing::Waiting { zone, since: now };
    Ok(())
}

/// The register 12 write attaching the found sensor, and the step it moves
/// to once queued.
pub fn attach_write(st: &BusState, now: Instant) -> Result<(Record, Pairing), String> {
    if let Some(why) = unavailable(st) {
        return Err(why.into());
    }
    let Pairing::Found {
        zone, sensor, rev, ..
    } = st.pairing
    else {
        return Err("no sensor is waiting to be attached".into());
    };
    let (t, u) = st.unit.expect("checked");
    Ok((
        sensor_attach(t, u, sensor, zone),
        Pairing::Attaching {
            zone,
            sensor,
            rev,
            since: now,
        },
    ))
}

/// Status for the web app: availability, current step, remembered uids.
pub fn status(st: &BusState) -> Value {
    let mut v = st.pairing.to_json();
    v["available"] = json!(unavailable(st).is_none());
    if let Some(why) = unavailable(st) {
        v["reason"] = json!(why);
    }
    v["paired"] = json!(st.app.paired_sensors);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::Bridge;
    use crate::frame::encode;

    /// An active, Steady bus with unit 07:abcde and two zones (1 without
    /// a sensor), as the simulator reports it.
    fn steady() -> (BusState, Instant) {
        let t = Instant::now();
        let (mut b, h) = Bridge::new(TxMode::ListenOnly, t);
        b.on_bytes(
            &encode(
                "getCAN 1 0703abcde0501010330000100 0703abcde0301e40030000000 \
                 0703abcde0302e40130190400",
            ),
            t,
        );
        let mut st = h.snapshot();
        st.mode = TxMode::Active;
        st.phase = Some(Phase::Steady);
        assert_eq!(st.unit, Some((7, 0xabcde)));
        (st, t)
    }

    fn rec(s: &str) -> Record {
        Record::parse(s).unwrap()
    }

    #[test]
    fn pairs_a_sensor_as_in_the_spec_example() {
        let (mut st, t) = steady();
        assert_eq!(unavailable(&st), None);
        assert!(start(&mut st, 9, t).unwrap_err().contains("no zone 9"));
        start(&mut st, 1, t).unwrap();
        assert_eq!(status(&st)["state"], "waiting");
        let unit = st.unit;
        // Not a request (no pair bit / uid 0) and other units: ignored.
        let mut p = st.pairing.clone();
        p.observe(&rec("0703abcde1201613d000e0000"), unit, t);
        p.observe(&rec("0703abcde1200000040000000"), unit, t);
        p.observe(&rec("0703fffff1201613d400e0000"), unit, t);
        assert!(matches!(p, Pairing::Waiting { zone: 1, .. }));
        // The spec's request: sensor 01613d, rev 0e.
        p.observe(&rec("0703abcde1201613d400e0000"), unit, t);
        st.pairing = p;
        let s = status(&st);
        assert_eq!(
            (s["state"].as_str(), s["sensorUid"].as_str()),
            (Some("found"), Some("01613d"))
        );
        assert_eq!(s["sensorMajorRev"], 14);
        // Confirm: the spec's attach write.
        let (w, next) = attach_write(&st, t).unwrap();
        assert_eq!(w.to_string(), "0701abcde1201613d01000000");
        st.pairing = next;
        // A report without a sensor does not confirm; one with does.
        assert_eq!(
            st.pairing
                .observe(&rec("0703abcde0301e40030000000"), unit, t),
            None
        );
        assert_eq!(
            st.pairing
                .observe(&rec("0703abcde0301e40130180300"), unit, t),
            Some((1, 0x01613d))
        );
        assert_eq!(status(&st)["state"], "done");
    }

    #[test]
    fn steps_time_out_and_unavailable_cases_refuse() {
        let (mut st, t) = steady();
        start(&mut st, 1, t).unwrap();
        st.pairing.expire(t + WAIT);
        assert_eq!(status(&st)["state"], "failed");
        assert!(status(&st)["reason"]
            .as_str()
            .unwrap()
            .contains("pair button"));
        assert!(attach_write(&st, t).unwrap_err().contains("no sensor"));
        // Found but never confirmed; attaching but never reported.
        st.pairing = Pairing::Found {
            zone: 1,
            sensor: 1,
            rev: 0,
            since: t,
        };
        st.pairing.expire(t + WAIT);
        assert!(matches!(st.pairing, Pairing::Failed { .. }));
        st.pairing = Pairing::Attaching {
            zone: 1,
            sensor: 1,
            rev: 0,
            since: t,
        };
        st.pairing
            .observe(&rec("0703abcde0301e40130180300"), st.unit, t + WAIT);
        assert!(matches!(st.pairing, Pairing::Failed { .. }));
        // Legacy box, listen-only, not Steady.
        let mut l = st.clone();
        l.legacy = true;
        assert!(start(&mut l, 1, t).unwrap_err().contains("XML type"));
        let mut lo = st.clone();
        lo.mode = TxMode::ListenOnly;
        assert!(start(&mut lo, 1, t).unwrap_err().contains("listen-only"));
        let mut ns = st.clone();
        ns.phase = None;
        assert!(start(&mut ns, 1, t).is_err());
        assert_eq!(status(&ns)["available"], false);
    }
}
