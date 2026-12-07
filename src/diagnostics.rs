//! Zone sensor diagnostics (pure), for `GET /ductbridge/diagnostics`.
//!
//! Per zone: when the measured temperature (register 03) and the RF
//! strength (register 04 byte 6) last changed, and the sensor flags: sensor
//! fitted (03 sensor type > 0), sensor clash and low battery (04 error bits
//! 0 and 1). A rolling record keeps the last [`MAX_EVENTS`] flag changes,
//! each with every zone's temperature and RF strength at that moment;
//! clash and low-battery changes are also logged at info.
//!
//! A sensor zone whose temperature and RF strength have not changed for
//! the configured time (`AppState::diagnostics`, default 6 h) while another
//! sensor zone's have is flagged "may be missing". Observed on a real box
//! (firmware 6.2): a silent sensor is reported as low battery after about 9
//! minutes, and a clash when two transmitters use the same System ID and
//! zone.
//!
//! Kept in memory only (since ductbridge started); times in the JSON are
//! seconds ago.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::record::Record;
use crate::registers::{ZoneConfig, ZoneState};

/// Flag changes kept.
pub const MAX_EVENTS: usize = 20;

/// Error bits in register 04 byte 5.
const CLASH: u8 = 0x01;
const LOW_BATTERY: u8 = 0x02;

#[derive(Debug, Clone, Default, PartialEq)]
struct ZoneDiag {
    first_seen: Option<Instant>,
    temp: Option<Option<f32>>,
    temp_changed: Option<Instant>,
    rssi: Option<u8>,
    rssi_changed: Option<Instant>,
    fitted: Option<bool>,
    /// (clash, low battery), once register 04 has been seen.
    errors: Option<(bool, bool)>,
    may_be_missing: bool,
}

impl ZoneDiag {
    /// The last time anything showed the sensor is alive.
    fn last_sign(&self) -> Option<Instant> {
        [self.temp_changed, self.rssi_changed, self.first_seen]
            .into_iter()
            .flatten()
            .max()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    at: Instant,
    zone: u8,
    /// "sensorClash", "lowBattery" or "sensorFitted".
    what: &'static str,
    on: bool,
    /// Every zone's (temperature, RF strength) at that moment.
    zones: BTreeMap<u8, (Option<f32>, Option<u8>)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Diagnostics {
    zones: BTreeMap<u8, ZoneDiag>,
    events: VecDeque<Event>,
}

impl Diagnostics {
    /// A register 03 or 04 record from the primary unit.
    pub fn observe(&mut self, r: &Record, now: Instant, missing_after: Duration) {
        let mut changes: Vec<(u8, &'static str, bool)> = Vec::new();
        match r.register {
            ZoneState::REG => {
                let Ok(z) = ZoneState::decode(r) else { return };
                let d = self.zones.entry(z.zone).or_default();
                d.first_seen.get_or_insert(now);
                let fitted = z.sensor_type > 0;
                let temp = if fitted { z.measured_temp } else { None };
                if d.temp.is_some_and(|t| t != temp) {
                    d.temp_changed = Some(now);
                }
                d.temp = Some(temp);
                if d.fitted.is_some_and(|f| f != fitted) {
                    changes.push((z.zone, "sensorFitted", fitted));
                }
                d.fitted = Some(fitted);
            }
            ZoneConfig::REG => {
                let Ok(c) = ZoneConfig::decode(r) else { return };
                let d = self.zones.entry(c.zone).or_default();
                d.first_seen.get_or_insert(now);
                if d.rssi.is_some_and(|v| v != c.rssi) {
                    d.rssi_changed = Some(now);
                }
                d.rssi = Some(c.rssi);
                let errors = (c.error & CLASH != 0, c.error & LOW_BATTERY != 0);
                if let Some((clash, low)) = d.errors {
                    if clash != errors.0 {
                        changes.push((c.zone, "sensorClash", errors.0));
                    }
                    if low != errors.1 {
                        changes.push((c.zone, "lowBattery", errors.1));
                    }
                }
                d.errors = Some(errors);
            }
            _ => return,
        }
        for (zone, what, on) in changes {
            let zones = self.readings();
            if what != "sensorFitted" {
                crate::log_info!(
                    "zone {zone}: {} {}; zones: {}",
                    if what == "sensorClash" {
                        "sensor clash"
                    } else {
                        "low battery"
                    },
                    if on { "on" } else { "off" },
                    describe(&zones)
                );
            }
            self.events.push_back(Event {
                at: now,
                zone,
                what,
                on,
                zones,
            });
            while self.events.len() > MAX_EVENTS {
                self.events.pop_front();
            }
        }
        self.check_missing(now, missing_after);
    }

    fn readings(&self) -> BTreeMap<u8, (Option<f32>, Option<u8>)> {
        self.zones
            .iter()
            .map(|(&n, d)| (n, (d.temp.flatten(), d.rssi)))
            .collect()
    }

    fn stale(d: &ZoneDiag, now: Instant, after: Duration) -> bool {
        d.last_sign()
            .is_some_and(|t| now.saturating_duration_since(t) >= after)
    }

    /// Flag (and log once) sensor zones that have gone quiet while others
    /// have not.
    fn check_missing(&mut self, now: Instant, after: Duration) {
        let sensors: Vec<u8> = self
            .zones
            .iter()
            .filter(|(_, d)| d.fitted == Some(true))
            .map(|(&n, _)| n)
            .collect();
        for &n in &sensors {
            let others_alive = sensors
                .iter()
                .any(|&o| o != n && !Self::stale(&self.zones[&o], now, after));
            let d = self.zones.get_mut(&n).expect("listed");
            let missing = others_alive && Self::stale(d, now, after);
            if missing != d.may_be_missing {
                if missing {
                    crate::log_warn!(
                        "zone {n}: sensor may be missing: its temperature and signal have not changed for {:.1} h while other zones' have",
                        after.as_secs_f32() / 3600.0
                    );
                } else {
                    crate::log_info!("zone {n}: sensor reporting changes again");
                }
                d.may_be_missing = missing;
            }
        }
        for d in self.zones.values_mut() {
            if d.fitted != Some(true) {
                d.may_be_missing = false;
            }
        }
    }

    pub fn to_json(&self, now: Instant, missing_after: Duration) -> Value {
        let ago = |t: Option<Instant>| t.map(|t| now.saturating_duration_since(t).as_secs());
        let mut zones = Map::new();
        for (n, d) in &self.zones {
            let missing = d.fitted == Some(true)
                && Self::stale(d, now, missing_after)
                && self.zones.iter().any(|(o, od)| {
                    o != n && od.fitted == Some(true) && !Self::stale(od, now, missing_after)
                });
            zones.insert(
                n.to_string(),
                json!({
                    "sensor": d.fitted,
                    "measuredTemp": d.temp.flatten().map(tenths),
                    "rssi": d.rssi,
                    "sensorClash": d.errors.map(|e| e.0),
                    "lowBattery": d.errors.map(|e| e.1),
                    "tempChangedSecondsAgo": ago(d.temp_changed),
                    "rssiChangedSecondsAgo": ago(d.rssi_changed),
                    "watchedSeconds": ago(d.first_seen),
                    "mayBeMissing": missing,
                }),
            );
        }
        let events: Vec<Value> = self
            .events
            .iter()
            .rev()
            .map(|e| {
                let zones: Map<String, Value> = e
                    .zones
                    .iter()
                    .map(|(n, (t, r))| {
                        (
                            n.to_string(),
                            json!({"measuredTemp": t.map(tenths), "rssi": r}),
                        )
                    })
                    .collect();
                json!({
                    "secondsAgo": ago(Some(e.at)),
                    "zone": e.zone,
                    "event": e.what,
                    "on": e.on,
                    "zones": zones,
                })
            })
            .collect();
        json!({
            "missingAfterHours": (missing_after.as_secs_f64() / 3.6).round() / 1000.0,
            "zones": zones,
            "events": events,
        })
    }
}

/// One decimal, as f64 (so JSON shows 25.1, not 25.100000381).
fn tenths(t: f32) -> f64 {
    (f64::from(t) * 10.0).round() / 10.0
}

fn describe(zones: &BTreeMap<u8, (Option<f32>, Option<u8>)>) -> String {
    zones
        .iter()
        .map(|(n, (t, r))| {
            let t = t.map_or("-".into(), |t| format!("{t:.1} °C"));
            let r = r.map_or("-".into(), |r| r.to_string());
            format!("{n} {t} RF {r}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(s: &str) -> Record {
        Record::parse(s).unwrap()
    }

    const H6: Duration = Duration::from_secs(6 * 3600);

    /// Zone 1 and 2 with sensors; temps and RSSI as given.
    fn feed(d: &mut Diagnostics, t: Instant, temp1: u8, temp2: u8, err1: u8, rssi2: u8) {
        d.observe(&rec(&format!("0703abcde0301e40130{temp1:02x}0400")), t, H6);
        d.observe(&rec(&format!("0703abcde0302e40130{temp2:02x}0100")), t, H6);
        d.observe(&rec(&format!("0703abcde040100640000{err1:02x}50")), t, H6);
        d.observe(&rec(&format!("0703abcde04020064000000{rssi2:02x}")), t, H6);
    }

    #[test]
    fn records_flag_changes_with_every_zones_readings() {
        let t = Instant::now();
        let mut d = Diagnostics::default();
        feed(&mut d, t, 24, 25, 0, 0x40);
        assert!(d.events.is_empty(), "first values are not changes");
        // Zone 1 low battery, then clash and low battery off.
        feed(
            &mut d,
            t + Duration::from_secs(60),
            24,
            25,
            LOW_BATTERY,
            0x40,
        );
        feed(&mut d, t + Duration::from_secs(120), 24, 25, CLASH, 0x40);
        let v = d.to_json(t + Duration::from_secs(180), H6);
        let ev = v["events"].as_array().unwrap();
        assert_eq!(ev.len(), 3);
        // Newest first (within one report: clash, then low battery).
        assert_eq!(
            (ev[0]["event"].as_str(), ev[0]["on"].as_bool()),
            (Some("lowBattery"), Some(false))
        );
        assert_eq!(
            (ev[1]["event"].as_str(), ev[1]["on"].as_bool()),
            (Some("sensorClash"), Some(true))
        );
        assert_eq!(ev[0]["secondsAgo"], 60);
        assert_eq!(ev[2]["event"], "lowBattery");
        assert_eq!(
            ev[2]["zones"]["2"],
            json!({"measuredTemp": 25.1, "rssi": 0x40})
        );
        assert_eq!(v["zones"]["1"]["sensorClash"], true);
        assert_eq!(v["zones"]["1"]["lowBattery"], false);
        // A sensor removed from zone 2 (sensor type 0) is an event too.
        d.observe(&rec("0703abcde0302e40030000000"), t, H6);
        assert_eq!(d.events.back().unwrap().what, "sensorFitted");
        // Only the last MAX_EVENTS are kept.
        for i in 0..30u64 {
            feed(
                &mut d,
                t + Duration::from_secs(i),
                24,
                25,
                (i % 2) as u8 * LOW_BATTERY,
                0x40,
            );
        }
        assert_eq!(d.events.len(), MAX_EVENTS);
    }

    #[test]
    fn flags_a_quiet_sensor_while_others_change() {
        let t = Instant::now();
        let mut d = Diagnostics::default();
        feed(&mut d, t, 24, 25, 0, 0x40);
        // Zone 2's temperature and RSSI keep changing; zone 1's never.
        let mut now = t;
        for i in 0..7u8 {
            now = t + Duration::from_secs(3600 * u64::from(i) + 1800);
            feed(&mut d, now, 24, 20 + i % 2, 0, 0x40 + i);
        }
        let v = d.to_json(now, H6);
        assert_eq!(v["zones"]["1"]["mayBeMissing"], true, "{v}");
        assert_eq!(v["zones"]["2"]["mayBeMissing"], false);
        assert!(v["zones"]["1"]["tempChangedSecondsAgo"].is_null());
        assert_eq!(v["zones"]["2"]["rssiChangedSecondsAgo"], 0);
        assert!(d.zones[&1].may_be_missing);
        // Zone 1 changes again: cleared.
        feed(&mut d, now, 23, 21, 0, 0x50);
        assert!(!d.zones[&1].may_be_missing);
        // Everything quiet (e.g. the box stopped): nothing flagged.
        let v = d.to_json(now + H6 * 2, H6);
        assert_eq!(v["zones"]["1"]["mayBeMissing"], false);
        assert_eq!(v["zones"]["2"]["mayBeMissing"], false);
        assert_eq!(v["missingAfterHours"], 6.0);
        let odd = Duration::from_secs_f32(0.7 * 3600.0);
        assert_eq!(d.to_json(now, odd)["missingAfterHours"], 0.7);
    }
}
