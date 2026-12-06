//! Events (MyPlace `myMonitors`): "when this happens, do that" rules that
//! apps add, edit and delete, kept in the tablet-side state file and
//! reported in `getSystemData.myMonitors` as `{monitors, monitorsOrder}`.
//!
//! `GET /setMonitor?json={…}` adds or updates an event by `id`, merging the
//! top-level fields sent over the stored ones; `name: ""` deletes it.
//! Fields: `id`, `name`, `monitorEnabled`, `monitorSummary`, `activeDays`
//! (bitmask, bit 0 = Sunday), `startTime`, `endTime` (minutes after
//! midnight; equal = all day; the window may cross midnight, and then
//! belongs to the day it started on), `events` (triggers) and `actions`.
//! Unknown fields are stored as sent.
//!
//! Only one trigger fires: `events.zoneTempEnabled`, when any open zone with
//! a temperature sensor measures above `events.zoneTempThresholdValue` (or
//! below it with `events.zoneTempBelowThresholdSelected`), for
//! `events.zoneTempAirconId` "ac1" (or none given). It is edge-triggered: it
//! fires when the condition becomes true inside the days and window (also
//! when the window opens with it already true), and again only after every
//! such zone has come back past the threshold by [`REARM`] °C, or the window
//! has closed. Firing records `events.lastTriggeredTimestamp` (Unix seconds;
//! the original's unit is unverified).
//!
//! Only one action is applied: `actions.airconsEnabled` with
//! `actions.aircons`, through the same path as running a scene (MyUndo
//! first; settings the system cannot take are left out). Other triggers and
//! actions are stored but never fired; saving an event that uses them logs
//! that once. Events need the clock synchronised, like scene timers.

use std::collections::BTreeMap;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::bridge::{BusState, Plan};
use crate::state::sanitize_name;

/// Most events kept.
pub const MAX_MONITORS: usize = 32;
/// Longest accepted event id.
const MAX_ID: usize = 16;
/// Largest stored event, as JSON.
const MAX_MONITOR_BYTES: usize = 8 * 1024;
/// °C a zone must come back past the threshold before the event can fire
/// again (so a reading hovering at the threshold does not fire repeatedly).
pub const REARM: f32 = 0.5;
/// The trigger and action ductbridge acts on.
const TRIGGER: &str = "zoneTempEnabled";
const ACTION: &str = "airconsEnabled";

/// All events, as reported in `getSystemData.myMonitors`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Monitors {
    pub monitors: BTreeMap<String, Value>,
    pub monitors_order: Vec<String>,
}

impl Monitors {
    /// Repair a loaded file: drop invalid ids and non-object events, and
    /// make the order list match. Returns what was repaired.
    pub fn normalize(&mut self) -> Vec<String> {
        let mut fixed = Vec::new();
        self.monitors.retain(|id, m| {
            let ok = id_valid(id) && m.is_object();
            if !ok {
                fixed.push(format!("dropped invalid event {id:?}"));
            }
            ok
        });
        let mut seen = Vec::new();
        self.monitors_order.retain(|id| {
            let keep = self.monitors.contains_key(id) && !seen.contains(id);
            seen.push(id.clone());
            keep
        });
        for id in self.monitors.keys() {
            if !self.monitors_order.contains(id) {
                self.monitors_order.push(id.clone());
            }
        }
        fixed
    }
}

fn id_valid(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Enabled switches (`…Enabled: true`) in `obj` other than `supported`.
fn unsupported(obj: Option<&Value>, supported: &str) -> Vec<String> {
    obj.and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter(|(k, v)| {
                    k.ends_with("Enabled") && k.as_str() != supported && v.as_bool() == Some(true)
                })
                .map(|(k, _)| k.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// Type and range checks of the fields ductbridge uses.
fn check(m: &Map<String, Value>) -> Result<(), String> {
    let minute = |k: &str| match m.get(k) {
        None => Ok(()),
        Some(v) if v.as_u64().is_some_and(|n| n < 24 * 60) => Ok(()),
        Some(v) => Err(format!("event {k} {v} invalid (minutes after midnight)")),
    };
    minute("startTime")?;
    minute("endTime")?;
    if let Some(v) = m.get("activeDays") {
        if !v.as_u64().is_some_and(|d| d <= 0x7f) {
            return Err(format!("event activeDays {v} invalid (bitmask 0-127)"));
        }
    }
    if m.get("monitorEnabled").is_some_and(|v| !v.is_boolean()) {
        return Err("event monitorEnabled must be true or false".into());
    }
    if m.get("monitorSummary").is_some_and(|v| !v.is_string()) {
        return Err("event monitorSummary must be a string".into());
    }
    if let Some(ev) = m.get("events") {
        let ev = ev.as_object().ok_or("event events must be an object")?;
        for (k, v) in ev {
            let ok = match k.as_str() {
                TRIGGER | "zoneTempBelowThresholdSelected" => v.is_boolean(),
                "zoneTempThresholdValue" => v.as_f64().is_some_and(|t| (0.0..=50.0).contains(&t)),
                "zoneTempAirconId" => v.is_string(),
                _ => true,
            };
            if !ok {
                return Err(format!("event trigger {k} {v} invalid"));
            }
        }
    }
    if let Some(a) = m.get("actions") {
        let a = a.as_object().ok_or("event actions must be an object")?;
        if a.get(ACTION).is_some_and(|v| !v.is_boolean()) {
            return Err(format!("event action {ACTION} must be true or false"));
        }
        if let Some(ac) = a.get("aircons") {
            crate::scenes::check_aircons(ac)?;
        }
    }
    Ok(())
}

/// `GET /setMonitor?json={event}`: add or update an event by `id`, merging
/// the fields sent over the stored ones; `name: ""` deletes it.
pub fn set_monitor(query: &str, st: &BusState) -> Result<Plan, String> {
    let req = crate::api::json_param(query)?;
    let fields = req.as_object().ok_or("event must be a JSON object")?;
    let id = fields
        .get("id")
        .and_then(Value::as_str)
        .ok_or("event id missing")?
        .to_string();
    if !id_valid(&id) {
        return Err(format!(
            "event id {id:?} invalid (1-{MAX_ID} letters or digits)"
        ));
    }
    check(fields)?;
    let mut app = st.app.clone();
    let monitors = &mut app.monitors;
    if fields.get("name").and_then(Value::as_str) == Some("") {
        // Deleting one already gone succeeds (a retried request).
        let gone = monitors.monitors.remove(&id).is_none();
        monitors.monitors_order.retain(|m| *m != id);
        app.monitor_active.remove(&id);
        return Ok(Plan {
            app: Some(app),
            log: vec![if gone {
                format!("event {id} already deleted")
            } else {
                format!("event {id} deleted")
            }],
            ..Plan::default()
        });
    }
    let existing = monitors.monitors.get(&id).cloned();
    if existing.is_none() && monitors.monitors.len() >= MAX_MONITORS {
        return Err(format!("at most {MAX_MONITORS} events"));
    }
    let mut m: Map<String, Value> = match existing {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    // ductbridge keeps the time it last fired, whatever the app sends.
    let last = m
        .get("events")
        .and_then(|e| e.get("lastTriggeredTimestamp"))
        .cloned();
    for (k, v) in fields {
        m.insert(k.clone(), v.clone());
    }
    if let Some(ev) = m.get_mut("events").and_then(Value::as_object_mut) {
        ev.remove("lastTriggeredTimestamp");
        if let Some(t) = last {
            ev.insert("lastTriggeredTimestamp".into(), t);
        }
    }
    if let Some(a) = m.get_mut("actions").and_then(|a| a.get_mut("aircons")) {
        crate::scenes::normalize_fresh_air(a);
    }
    match m.get("name") {
        Some(Value::String(n)) => {
            let clean = sanitize_name(n).map_err(|e| format!("event name: {e}"))?;
            m.insert("name".into(), Value::String(clean));
        }
        Some(_) => return Err("event name must be a string".into()),
        None => return Err(format!("new event {id} needs a name")),
    }
    m.insert("id".into(), Value::String(id.clone()));
    let value = Value::Object(m);
    if value.to_string().len() > MAX_MONITOR_BYTES {
        return Err(format!("event larger than {MAX_MONITOR_BYTES} bytes"));
    }
    let new = !monitors.monitors.contains_key(&id);
    let mut log = vec![format!(
        "event {id} {}",
        if new { "added" } else { "updated" }
    )];
    let ignored: Vec<String> = unsupported(value.get("events"), TRIGGER)
        .into_iter()
        .chain(unsupported(value.get("actions"), ACTION))
        .collect();
    if !ignored.is_empty() {
        log.push(format!(
            "event {id}: {} stored but never fired (ductbridge only acts on {TRIGGER} and {ACTION})",
            ignored.join(", ")
        ));
    }
    monitors.monitors.insert(id.clone(), value);
    if new {
        monitors.monitors_order.push(id);
    }
    Ok(Plan {
        app: Some(app),
        log,
        ..Plan::default()
    })
}

/// The local day (days since 1970) on which the window `l` falls in
/// started, if `l` is inside the event's days and window. A window crossing
/// midnight belongs to the day it started; an all-day window to its day.
fn window_day(m: &Value, l: crate::features::Local) -> Option<u32> {
    let get = |k: &str| m.get(k).and_then(Value::as_u64);
    let days = get("activeDays").unwrap_or(0);
    let start = get("startTime").unwrap_or(0).min(24 * 60 - 1) as u16;
    let end = get("endTime").unwrap_or(0).min(24 * 60 - 1) as u16;
    let (inside, yesterday) = if start == end {
        (true, false)
    } else if start < end {
        ((start..end).contains(&l.minute), false)
    } else if l.minute >= start {
        (true, false)
    } else {
        // Crossing midnight: the early part belongs to the day before.
        (l.minute < end, true)
    };
    let (weekday, day) = if yesterday {
        ((l.weekday + 6) % 7, l.day.checked_sub(1)?)
    } else {
        (l.weekday, l.day)
    };
    (inside && days >> weekday & 1 == 1).then_some(day)
}

/// The zone-temperature condition: `Some(true)` when any open sensor zone
/// is past the threshold, `Some(false)` when every one is back past it by
/// [`REARM`], `None` in between (keeps the previous state).
fn zone_temp(v: &crate::api::View, ev: &Value) -> Option<bool> {
    let threshold = ev.get("zoneTempThresholdValue")?.as_f64()? as f32;
    let below = ev
        .get("zoneTempBelowThresholdSelected")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // Only the zones the box reports now (a removed zone's last reading
    // stays in the mirror).
    let temps: Vec<f32> = (1..=v.zone_count())
        .filter_map(|n| v.zone(n).map(|(z, _)| z))
        .filter(|z| z.open && z.sensor_type > 0)
        .filter_map(|z| z.measured_temp)
        .collect();
    let past = |m: f32, margin: f32| {
        if below {
            m < threshold - margin
        } else {
            m > threshold + margin
        }
    };
    if temps.iter().any(|&m| past(m, 0.0)) {
        Some(true)
    } else if temps.iter().all(|&m| !past(m, -REARM)) {
        Some(false)
    } else {
        None
    }
}

/// Is this event's trigger one ductbridge fires, for this aircon?
fn fires(ev: &Value) -> bool {
    ev.get(TRIGGER).and_then(Value::as_bool) == Some(true)
        && ev
            .get("zoneTempAirconId")
            .and_then(Value::as_str)
            .is_none_or(|a| a.is_empty() || a == "ac1")
}

/// Events, for the controller to run every evaluation: fires at most one
/// event whose condition just became true and records it as active for the
/// window it fired in (`AppState::monitor_active`: id → window day), so a
/// restart within that window does not fire it again, but a later window
/// does, even if ductbridge missed the gap between them. Another event that
/// became true in the same evaluation is left inactive and fires on the
/// next one. Does nothing while the clock is unknown, and while the API
/// could not answer (discovery incomplete, unit offline), so stale
/// readings never fire an event whose action could not be applied.
pub fn tick(st: &BusState, now: Instant) -> Plan {
    let Some(l) = st.local else {
        return Plan::default();
    };
    let Ok(v) = crate::api::view(st, now) else {
        return Plan::default();
    };
    let mut app = st.app.clone();
    let mut fire = None;
    for id in &st.app.monitors.monitors_order {
        let Some(m) = st.app.monitors.monitors.get(id) else {
            continue;
        };
        let ev = m.get("events").cloned().unwrap_or(Value::Null);
        let window = (m.get("monitorEnabled").and_then(Value::as_bool) == Some(true) && fires(&ev))
            .then(|| window_day(m, l))
            .flatten();
        let Some(day) = window else {
            app.monitor_active.remove(id);
            continue;
        };
        let was = st.app.monitor_active.get(id) == Some(&day);
        let is = zone_temp(&v, &ev).unwrap_or(was);
        if !is {
            app.monitor_active.remove(id);
        } else if !was {
            if fire.is_none() {
                fire = Some(id.clone());
                app.monitor_active.insert(id.clone(), day);
            } else {
                // Its turn comes next evaluation.
                app.monitor_active.remove(id);
            }
        }
    }
    let Some(id) = fire else {
        return Plan {
            app: (app != st.app).then_some(app),
            ..Plan::default()
        };
    };
    let m = &st.app.monitors.monitors[&id];
    let name = m.get("name").and_then(Value::as_str).unwrap_or(&id);
    let what = format!("event {id} ({name})");
    let actions = m.get("actions");
    let mut plan = if actions.and_then(|a| a.get(ACTION)).and_then(Value::as_bool) == Some(true) {
        let scene = serde_json::json!({ "aircons": actions.and_then(|a| a.get("aircons")) });
        let mut s = st.clone();
        s.app = app.clone();
        match crate::scenes::apply(&s, &what, &scene, true, now) {
            Ok(p) => p,
            Err(e) => Plan {
                warnings: vec![format!("{what}: could not apply its aircon settings: {e}")],
                ..Plan::default()
            },
        }
    } else {
        Plan {
            log: vec![format!("{what}: triggered; no aircon action to apply")],
            ..Plan::default()
        }
    };
    let app = plan.app.get_or_insert(app);
    if let Some(ev) = app
        .monitors
        .monitors
        .get_mut(&id)
        .and_then(|m| m.get_mut("events"))
        .and_then(Value::as_object_mut)
    {
        ev.insert("lastTriggeredTimestamp".into(), l.unix.into());
    }
    plan.log
        .push(format!("{what}: triggered by zone temperature"));
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::Local;
    use crate::record::Record;
    use crate::registers::ZoneState;

    fn ready() -> BusState {
        crate::api::tests::state()
    }

    fn local(minute: u16, weekday: u8) -> Option<Local> {
        Some(Local {
            minute,
            weekday,
            day: 100,
            unix: 8_640_000 + minute as u64 * 60,
        })
    }

    fn set(s: &BusState, json: &str) -> Result<BusState, String> {
        let p = set_monitor(&format!("json={json}"), s)?;
        let mut s = s.clone();
        s.app = p.app.unwrap();
        Ok(s)
    }

    /// Zone 2 (RF sensor) open and measuring `temp`.
    fn zone2(s: &mut BusState, open: bool, temp: f32) {
        let whole = temp.trunc() as u8;
        let dec = ((temp - temp.trunc()) * 10.0).round() as u8;
        let pct = if open { 0xb2 } else { 0x32 };
        let r =
            Record::parse(&format!("0703abcde0302{pct:02x}0130{whole:02x}{dec:02x}00")).unwrap();
        s.registers.insert((0x07, 0xabcde, ZoneState::REG, 2), r);
    }

    /// Hot afternoon: weekdays 12:00–18:00, above 26 °C → cool to 22 °C.
    const HOT: &str = r#"{"id":"m1","name":"Hot","monitorEnabled":true,
        "monitorSummary":"When a room is above 26","activeDays":62,
        "startTime":720,"endTime":1080,
        "events":{"zoneTempEnabled":true,"zoneTempAirconId":"ac1",
                  "zoneTempThresholdValue":26,"zoneTempBelowThresholdSelected":false},
        "actions":{"airconsEnabled":true,
                   "aircons":{"ac1":{"info":{"state":"on","mode":"cool","setTemp":22}}}}}"#;

    fn hot(minute: u16, weekday: u8, temp: f32) -> BusState {
        let mut s = set(&ready(), HOT).unwrap();
        s.local = local(minute, weekday);
        zone2(&mut s, true, temp);
        s
    }

    fn apply(s: &BusState, p: &Plan) -> BusState {
        let mut s = s.clone();
        if let Some(a) = &p.app {
            s.app = a.clone();
        }
        s
    }

    #[test]
    fn add_edit_delete_and_report() {
        let s = set(&ready(), HOT).unwrap();
        assert_eq!(s.app.monitors.monitors_order, ["m1"]);
        let s = set(&s, r#"{"id":"m1","monitorEnabled":false,"future":1}"#).unwrap();
        let m = &s.app.monitors.monitors["m1"];
        assert_eq!(
            (m["name"].as_str(), m["monitorEnabled"].as_bool()),
            (Some("Hot"), Some(false))
        );
        assert_eq!(m["future"], 1);
        let s = set(&s, r#"{"id":"m2","name":"Cold"}"#).unwrap();
        assert_eq!(s.app.monitors.monitors_order, ["m1", "m2"]);
        let d =
            crate::api::system_data(&s, &crate::api::ApiInfo::default(), Instant::now()).unwrap();
        assert_eq!(
            d["myMonitors"]["monitorsOrder"],
            serde_json::json!(["m1", "m2"])
        );
        assert_eq!(d["myMonitors"]["monitors"]["m2"]["name"], "Cold");
        let s = set(&s, r#"{"id":"m1","name":""}"#).unwrap();
        assert_eq!(s.app.monitors.monitors_order, ["m2"]);
        // Again (a retried request): succeeds, nothing changes.
        let again = set(&s, r#"{"id":"m1","name":""}"#).unwrap();
        assert_eq!(again.app.monitors, s.app.monitors);
    }

    #[test]
    fn bad_requests_are_refused() {
        for (json, why) in [
            (r#"{"name":"x"}"#, "id missing"),
            (r#"{"id":"m 1","name":"x"}"#, "invalid"),
            (r#"{"id":"m1"}"#, "needs a name"),
            (r#"{"id":"m1","name":"x","startTime":1440}"#, "startTime"),
            (r#"{"id":"m1","name":"x","activeDays":128}"#, "activeDays"),
            (
                r#"{"id":"m1","name":"x","monitorEnabled":1}"#,
                "monitorEnabled",
            ),
            (
                r#"{"id":"m1","name":"x","events":{"zoneTempThresholdValue":"hot"}}"#,
                "zoneTemp",
            ),
            (
                r#"{"id":"m1","name":"x","actions":{"aircons":{"ac1":{"info":{"setTemp":40}}}}}"#,
                "setTemp",
            ),
            (r#"[1]"#, "object"),
        ] {
            let e = set(&ready(), json).unwrap_err();
            assert!(e.contains(why), "{json}: {e}");
        }
        let mut s = ready();
        for n in 0..MAX_MONITORS {
            s = set(&s, &format!(r#"{{"id":"m{n}","name":"n{n}"}}"#)).unwrap();
        }
        assert!(set(&s, r#"{"id":"mx","name":"one too many"}"#).is_err());
    }

    #[test]
    fn unsupported_triggers_and_actions_are_stored_and_logged() {
        let p = set_monitor(
            r#"json={"id":"m1","name":"x","events":{"motionEnabled":true},"actions":{"lightsEnabled":true}}"#,
            &ready(),
        )
        .unwrap();
        assert!(
            p.log
                .iter()
                .any(|l| l.contains("motionEnabled, lightsEnabled")),
            "{:?}",
            p.log
        );
        assert_eq!(
            p.app.unwrap().monitors.monitors["m1"]["events"]["motionEnabled"],
            true
        );
        // Never fires, however hot.
        let mut s = set(
            &ready(),
            r#"{"id":"m1","name":"x","monitorEnabled":true,"activeDays":127,
            "events":{"motionEnabled":true,"zoneTempThresholdValue":20},
            "actions":{"airconsEnabled":true,"aircons":{"ac1":{"info":{"state":"off"}}}}}"#,
        )
        .unwrap();
        s.local = local(600, 1);
        zone2(&mut s, true, 30.0);
        assert_eq!(tick(&s, Instant::now()), Plan::default());
    }

    #[test]
    fn fires_once_when_a_zone_gets_too_hot() {
        let t = Instant::now();
        // Monday 13:00, 25 °C: armed, not fired.
        let s = hot(780, 1, 25.0);
        let p = tick(&s, t);
        assert!(p.writes.is_empty() && p.app.is_none(), "{p:?}");
        // 26.5 °C: fires, applying the aircon settings (cool, 22 °C).
        let s = hot(780, 1, 26.5);
        let p = tick(&s, t);
        assert_eq!(
            p.writes.iter().map(|r| r.to_string()).collect::<Vec<_>>(),
            ["0701abcde050101032c000100"]
        );
        let app = p.app.as_ref().unwrap();
        assert!(app.monitor_active.contains_key("m1"));
        assert_eq!(
            app.monitors.monitors["m1"]["events"]["lastTriggeredTimestamp"],
            8_640_000 + 780 * 60
        );
        // MyUndo saved first.
        assert_eq!(
            app.scenes.scenes["s0"]["aircons"]["ac1"]["info"]["setTemp"],
            24.0
        );
        assert!(p.log.iter().any(|l| l.contains("triggered")));
        // Still hot: does not fire again.
        let s = apply(&s, &p);
        assert_eq!(tick(&s, t), Plan::default());
        // 25.8 °C: not back by the re-arm margin; stays active.
        let mut s2 = s.clone();
        zone2(&mut s2, true, 25.8);
        assert_eq!(tick(&s2, t), Plan::default());
        // 25.4 °C: re-armed; hot again later fires again.
        zone2(&mut s2, true, 25.4);
        let p = tick(&s2, t);
        assert!(!p.app.as_ref().unwrap().monitor_active.contains_key("m1"));
        let mut s3 = apply(&s2, &p);
        zone2(&mut s3, true, 27.0);
        assert_eq!(tick(&s3, t).writes.len(), 1);
        // Saving the event again keeps the timestamp.
        let s4 = set(
            &apply(&s, &p),
            r#"{"id":"m1","events":{"zoneTempEnabled":true,
            "zoneTempThresholdValue":27,"lastTriggeredTimestamp":1}}"#,
        )
        .unwrap();
        assert_eq!(
            s4.app.monitors.monitors["m1"]["events"]["lastTriggeredTimestamp"],
            8_640_000 + 780 * 60
        );
    }

    #[test]
    fn only_in_its_days_and_window_with_a_clock() {
        let t = Instant::now();
        // Sunday (not active), before 12:00, at 18:00 (end): nothing.
        for s in [hot(780, 0, 30.0), hot(719, 1, 30.0), hot(1080, 1, 30.0)] {
            assert!(tick(&s, t).writes.is_empty(), "{:?}", s.local);
        }
        // No clock.
        let mut s = hot(780, 1, 30.0);
        s.local = None;
        assert_eq!(tick(&s, t), Plan::default());
        // Disabled.
        let s = set(&hot(780, 1, 30.0), r#"{"id":"m1","monitorEnabled":false}"#).unwrap();
        assert!(tick(&s, t).writes.is_empty());
        // A closed zone does not count.
        let mut s = hot(780, 1, 30.0);
        zone2(&mut s, false, 30.0);
        assert!(tick(&s, t).writes.is_empty());
        // Another aircon id: not this one.
        let s = set(
            &hot(780, 1, 30.0),
            r#"{"id":"m1","events":{"zoneTempEnabled":true,"zoneTempThresholdValue":26,"zoneTempAirconId":"ac2"}}"#,
        )
        .unwrap();
        assert!(tick(&s, t).writes.is_empty());
    }

    #[test]
    fn window_closing_re_arms_and_midnight_windows() {
        let t = Instant::now();
        let s = hot(780, 1, 30.0);
        let s = apply(&s, &tick(&s, t));
        assert!(s.app.monitor_active.contains_key("m1"));
        // Window closed: inactive. Next day's window opening while hot fires.
        let mut s2 = s.clone();
        s2.local = local(1100, 1);
        let s2 = apply(&s2, &tick(&s2, t));
        assert!(!s2.app.monitor_active.contains_key("m1"));
        let mut s3 = s2.clone();
        s3.local = local(720, 2);
        assert_eq!(tick(&s3, t).writes.len(), 1);

        // 22:00–06:00 on Fridays only, below 18 °C → heat.
        let night = r#"{"id":"m2","name":"Cold night","monitorEnabled":true,"activeDays":32,
            "startTime":1320,"endTime":360,
            "events":{"zoneTempEnabled":true,"zoneTempThresholdValue":18,"zoneTempBelowThresholdSelected":true},
            "actions":{"airconsEnabled":true,"aircons":{"ac1":{"info":{"mode":"heat"}}}}}"#;
        let mut s = set(&ready(), night).unwrap();
        zone2(&mut s, true, 17.0);
        // Saturday 03:00 belongs to Friday night: fires.
        s.local = local(180, 6);
        assert_eq!(tick(&s, t).writes.len(), 1);
        // Friday 03:00 belongs to Thursday night: does not.
        s.local = local(180, 5);
        assert!(tick(&s, t).writes.is_empty());
        // Friday 23:00: fires. 19 °C: not below.
        s.local = local(1380, 5);
        assert_eq!(tick(&s, t).writes.len(), 1);
        zone2(&mut s, true, 19.0);
        assert!(tick(&s, t).writes.is_empty());
    }

    #[test]
    fn without_an_aircon_action_it_only_records_the_trigger() {
        let s = set(
            &hot(780, 1, 30.0),
            r#"{"id":"m1","actions":{"airconsEnabled":false}}"#,
        )
        .unwrap();
        let p = tick(&s, Instant::now());
        assert!(p.writes.is_empty());
        let app = p.app.unwrap();
        assert!(app.monitor_active.contains_key("m1"));
        assert!(app.monitors.monitors["m1"]["events"]
            .get("lastTriggeredTimestamp")
            .is_some());
    }

    #[test]
    fn two_events_true_at_once_both_fire_in_turn() {
        let t = Instant::now();
        let s = hot(780, 1, 30.0);
        let s = set(
            &s,
            &HOT.replace(r#""id":"m1","name":"Hot""#, r#""id":"m2","name":"Hot too""#),
        )
        .unwrap();
        let p = tick(&s, t);
        assert_eq!(p.writes.len(), 1);
        let s = apply(&s, &p);
        assert!(s.app.monitor_active.contains_key("m1"));
        assert!(!s.app.monitor_active.contains_key("m2"), "waits its turn");
        let p = tick(&s, t);
        assert_eq!(p.writes.len(), 1, "m2 fires next evaluation");
        assert!(p.log.iter().any(|l| l.contains("m2")));
        let s = apply(&s, &p);
        assert_eq!(tick(&s, t), Plan::default());
    }

    #[test]
    fn fired_in_an_earlier_window_fires_again_in_a_later_one() {
        let t = Instant::now();
        // Fired on day 99; ductbridge was down when that window closed.
        let mut s = hot(780, 1, 30.0);
        s.app.monitor_active.insert("m1".into(), 99);
        assert_eq!(tick(&s, t).writes.len(), 1);
        // Fired earlier in this same window (a restart): not again.
        s.app.monitor_active.insert("m1".into(), 100);
        assert_eq!(tick(&s, t), Plan::default());
    }

    #[test]
    fn nothing_fires_while_the_unit_is_offline() {
        let s = hot(780, 1, 30.0);
        // Long after the last register: offline.
        let later = Instant::now() + std::time::Duration::from_secs(3600);
        assert_eq!(tick(&s, later), Plan::default());
        // Back online: fires then.
        assert_eq!(tick(&s, Instant::now()).writes.len(), 1);
    }

    #[test]
    fn zones_beyond_the_reported_count_are_ignored() {
        // The box reports 2 zones; an old reading for zone 3 is still in
        // the mirror.
        let mut s = hot(780, 1, 20.0);
        // Zone 3: open, RF sensor, 30.0 °C (above the 26 °C threshold).
        let r = Record::parse("0703abcde0303b201301e0000").unwrap();
        s.registers.insert((0x07, 0xabcde, ZoneState::REG, 3), r);
        assert_eq!(tick(&s, Instant::now()), Plan::default());
    }

    #[test]
    fn normalize_repairs_a_loaded_file() {
        let mut m = Monitors::default();
        m.monitors
            .insert("m1".into(), serde_json::json!({"id":"m1","name":"a"}));
        m.monitors.insert("m 2".into(), serde_json::json!({}));
        m.monitors.insert("m3".into(), serde_json::json!(3));
        m.monitors
            .insert("m4".into(), serde_json::json!({"id":"m4","name":"b"}));
        m.monitors_order = vec!["m4".into(), "m9".into(), "m4".into()];
        assert_eq!(m.normalize().len(), 2);
        assert_eq!(m.monitors_order, ["m4", "m1"]);
    }
}
