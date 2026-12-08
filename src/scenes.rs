//! Scenes (`myScenes`): saved aircon settings that apps can add, edit and
//! delete, kept in the tablet-side state file and reported in
//! `getSystemData`.
//!
//! Scenes are stored as the app sends them (the aircon settings, timers,
//! days, and any fields ductbridge does not use) and listed in
//! `scenesOrder`.
//!
//! Running a scene ([`run`]: `runScene`, `runNow`, or its timer) applies its
//! aircon and zone settings through the same validation as `setAircon`.
//! Settings the system cannot take are left out rather than failing the
//! whole scene (MyZone or a zone setpoint on a zone without a sensor, zones
//! it does not have, fresh air "none"). With `airconStopTimeEnabled`, the
//! unit is turned off at `airconStopTime` if that is later the same day
//! (unverified: whether the original also stops a scene run after its stop
//! time, the next day). [`tick`] runs scenes on their timers: `timerEnabled`,
//! on a day in `activeDays`, within 5 minutes after `startTime`, once a
//! day, and only while the clock is synchronised. Lights, things, Sonos and
//! the like are stored but never acted on.
//!
//! Shapes follow observed behaviour of the original tablet: scenes keyed by
//! id (e.g. `s10001`), each with `id`, `name`, `summary`, `aircons`,
//! `timerEnabled`, `startTime` (minutes after midnight), `activeDays`
//! (bitmask, bit 0 = Sunday), `airconStopTimeEnabled`, `airconStopTime`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use std::time::Instant;

use crate::bridge::{BusState, Plan};
use crate::registers::{ZoneState, MAX_SET_TEMP, MAX_ZONES, MIN_SET_TEMP};
use crate::state::sanitize_name;

/// Most scenes kept.
pub const MAX_SCENES: usize = 32;
/// Longest accepted scene id.
const MAX_ID: usize = 16;
/// Largest stored scene, as JSON.
const MAX_SCENE_BYTES: usize = 8 * 1024;

/// All scenes, as reported in `getSystemData.myScenes`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Scenes {
    pub scenes: BTreeMap<String, Value>,
    pub scenes_order: Vec<String>,
}

impl Default for Scenes {
    /// The built-ins MyWelcome, MyGoodbye, MyEco and MySunset, at their
    /// defaults (nothing to do), and no custom scenes.
    fn default() -> Self {
        let mut s = Scenes {
            scenes: BTreeMap::new(),
            scenes_order: Vec::new(),
        };
        s.add_missing_built_ins();
        s
    }
}

/// A built-in scene at its default: nothing set (the original only switched
/// light groups with them).
fn default_built_in(id: &str, name: &str) -> Value {
    serde_json::json!({
        "id": id,
        "name": name,
        "summary": "",
        "aircons": {},
        "lights": {},
        "monitors": {},
    })
}

impl Scenes {
    /// Built-ins s1–s4 always exist (s0, MyUndo, only once a scene has run).
    fn add_missing_built_ins(&mut self) {
        for (id, name) in BUILT_IN.iter().filter(|(id, _)| *id != UNDO) {
            self.scenes
                .entry(id.to_string())
                .or_insert_with(|| default_built_in(id, name));
        }
    }

    /// Repair a loaded file: drop invalid ids and non-object scenes, and
    /// make the order list match the scenes. Returns what was repaired.
    pub fn normalize(&mut self) -> Vec<String> {
        let mut fixed = Vec::new();
        self.scenes.retain(|id, s| {
            let ok = id_valid(id) && s.is_object();
            if !ok {
                fixed.push(format!("dropped invalid scene {id:?}"));
            }
            ok
        });
        let mut seen = Vec::new();
        self.scenes_order.retain(|id| {
            let keep =
                self.scenes.contains_key(id) && !seen.contains(id) && built_in_name(id).is_none();
            seen.push(id.clone());
            keep
        });
        for id in self.scenes.keys() {
            if built_in_name(id).is_none() && !self.scenes_order.contains(id) {
                self.scenes_order.push(id.clone());
            }
        }
        self.add_missing_built_ins();
        fixed
    }
}

fn id_valid(id: &str) -> bool {
    id.starts_with('s')
        && id.len() <= MAX_ID
        && id.len() > 1
        && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The app's built-in scenes. The official app always shows MyWelcome and
/// MyGoodbye as fixed buttons, so it sends these ids even when nothing is
/// stored. None is created up front; saving one creates it from what the app
/// sends; running one that is not stored does nothing; deleting or renaming
/// one is refused.
const BUILT_IN: [(&str, &str); 5] = [
    ("s0", "MyUndo"),
    ("s1", "MyWelcome"),
    ("s2", "MyGoodbye"),
    ("s3", "MyEco"),
    ("s4", "MySunset"),
];

/// The fields a save takes for a built-in scene.
const BUILT_IN_FIELDS: [&str; 6] = [
    "aircons",
    "lights",
    "things",
    "monitors",
    "sonos",
    "canMessages",
];

/// MyUndo: the scene each run saves the current aircon state into first.
const UNDO: &str = "s0";

/// The current aircon state as scene settings (what MyUndo restores), from
/// what the box reports. `None` until the system has been read.
fn snapshot(st: &BusState) -> Option<Value> {
    use crate::registers::{SystemStatus, ZoneInfo};
    let (t, u) = st.unit?;
    let reg = |r: u8, z: u8| st.registers.get(&(t, u, r, z));
    let s = SystemStatus::decode(reg(SystemStatus::REG, 0)?).ok()?;
    let zones = ZoneInfo::decode(reg(ZoneInfo::REG, 0)?).ok()?.zones;
    let mode = if st.app.my_auto_enabled && st.app.my_auto_selected {
        "myauto"
    } else {
        crate::api::mode_name(s.mode)
    };
    let mut info = serde_json::json!({
        "state": if s.on { "on" } else { "off" },
        "mode": mode,
        "fan": if st.offered.my_fan && st.app.my_fan_selected {
            "autoAA"
        } else {
            crate::api::FAN_NAMES[s.fan as usize]
        },
        "setTemp": s.set_temp,
        "myZone": s.my_zone,
    });
    if s.fresh_air > 0 {
        info["freshAirStatus"] = crate::api::FRESH_AIR_NAMES[s.fresh_air.min(2) as usize].into();
    }
    let mut zs = Map::new();
    for n in 1..=zones {
        let Some(z) = reg(ZoneState::REG, n).and_then(|r| ZoneState::decode(r).ok()) else {
            continue;
        };
        let mut o = serde_json::json!({
            "state": if z.open { "open" } else { "close" },
            "value": z.percent,
        });
        if z.sensor_type > 0 {
            o["setTemp"] = z.set_temp.into();
        }
        zs.insert(format!("z{n:02}"), o);
    }
    Some(serde_json::json!({
        "id": UNDO,
        "name": "MyUndo",
        "aircons": { "ac1": { "info": info, "zones": zs } },
    }))
}

fn built_in_name(id: &str) -> Option<&'static str> {
    BUILT_IN.iter().find(|(i, _)| *i == id).map(|(_, n)| *n)
}

/// Format-only checks of a scene's aircon settings on save: types and
/// ranges, as `setAircon` would accept them. Whether this system can take
/// them (zones, sensors) is decided when the scene runs.
pub(crate) fn check_aircons(v: &Value) -> Result<(), String> {
    let ac = v.as_object().ok_or("aircons must be an object")?;
    for (key, ac1) in ac {
        let ac1 = ac1
            .as_object()
            .ok_or_else(|| format!("aircons.{key} must be an object"))?;
        if let Some(info) = ac1.get("info") {
            let info = info.as_object().ok_or("aircon info must be an object")?;
            for (k, val) in info {
                let s = val.as_str();
                let ok = match k.as_str() {
                    "state" => matches!(s, Some("on" | "off")),
                    "mode" => matches!(
                        s,
                        Some("cool" | "heat" | "vent" | "dry" | "auto" | "myauto")
                    ),
                    "fan" => matches!(s, Some("low" | "medium" | "high" | "auto" | "autoAA")),
                    "setTemp" => val
                        .as_f64()
                        .is_some_and(|t| (MIN_SET_TEMP as f64..=MAX_SET_TEMP as f64).contains(&t)),
                    "myZone" => val.as_u64().is_some_and(|z| z <= MAX_ZONES as u64),
                    "freshAirStatus" | "freshAir" => matches!(s, Some("none" | "off" | "on")),
                    // Other fields are stored but not applied.
                    _ => true,
                };
                if !ok {
                    return Err(format!("scene aircon {k} {val} invalid"));
                }
            }
        }
        if let Some(zones) = ac1.get("zones") {
            let zones = zones.as_object().ok_or("scene zones must be an object")?;
            for (zk, z) in zones {
                let n = zk.strip_prefix('z').and_then(|n| n.parse::<u8>().ok());
                if !n.is_some_and(|n| (1..=MAX_ZONES).contains(&n)) {
                    return Err(format!("scene zone {zk:?} invalid"));
                }
                let z = z
                    .as_object()
                    .ok_or_else(|| format!("scene zone {zk} must be an object"))?;
                for (k, val) in z {
                    let ok = match k.as_str() {
                        "state" => matches!(val.as_str(), Some("open" | "close")),
                        "value" => val.as_u64().is_some_and(|p| p <= 100),
                        "setTemp" => val.as_f64().is_some_and(|t| {
                            (MIN_SET_TEMP as f64..=MAX_SET_TEMP as f64).contains(&t)
                        }),
                        _ => true,
                    };
                    if !ok {
                        return Err(format!("scene zone {zk} {k} {val} invalid"));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Store `freshAir` (sent by some app versions) as `freshAirStatus`.
pub(crate) fn normalize_fresh_air(aircons: &mut Value) {
    let Some(ac) = aircons.as_object_mut() else {
        return;
    };
    for ac1 in ac.values_mut() {
        if let Some(info) = ac1.get_mut("info").and_then(Value::as_object_mut) {
            if let Some(v) = info.remove("freshAir") {
                info.entry("freshAirStatus").or_insert(v);
            }
        }
    }
}

/// `GET /setScene?json={scene}` (or `/setLightScene`, which the official app
/// uses): add or update a scene by `id`, merging the fields sent over the
/// stored ones; `name: ""` deletes it.
pub fn set_scene(query: &str, st: &BusState, now: Instant) -> Result<Plan, String> {
    let req = crate::api::json_param(query)?;
    let fields = req.as_object().ok_or("scene must be a JSON object")?;
    let id = fields
        .get("id")
        .and_then(Value::as_str)
        .ok_or("scene id missing")?
        .to_string();
    if !id_valid(&id) {
        return Err(format!(
            "scene id {id:?} invalid (s followed by letters or digits)"
        ));
    }
    let mut app = st.app.clone();
    let mut log = Vec::new();
    let scenes = &mut app.scenes;

    let name = fields.get("name");
    let built_in = built_in_name(&id);
    // MyUndo is ductbridge's own snapshot, taken before each run.
    if id == UNDO {
        return Err("MyUndo (s0) is set automatically and cannot be saved".into());
    }
    if let Some(default) = built_in {
        match name.and_then(Value::as_str) {
            Some("") => return Err(format!("built-in scene {id} ({default}) cannot be deleted")),
            Some(n) if n.trim() != default => {
                return Err(format!("built-in scene {id} ({default}) cannot be renamed"))
            }
            _ => {}
        }
    }
    if let Some(a) = fields.get("aircons") {
        check_aircons(a)?;
    }
    if name.and_then(Value::as_str) == Some("") {
        // Deleting one already gone succeeds (a retried request).
        let gone = scenes.scenes.remove(&id).is_none();
        scenes.scenes_order.retain(|s| *s != id);
        log.push(if gone {
            format!("scene {id} already deleted")
        } else {
            format!("scene {id} deleted")
        });
        return Ok(Plan {
            app: Some(app),
            log,
            ..Plan::default()
        });
    }

    let existing = scenes.scenes.get(&id).cloned();
    // Built-ins do not count towards the limit.
    let custom = scenes
        .scenes
        .keys()
        .filter(|id| built_in_name(id).is_none())
        .count();
    if existing.is_none() && built_in.is_none() && custom >= MAX_SCENES {
        return Err(format!("at most {MAX_SCENES} scenes"));
    }
    let mut scene: Map<String, Value> = match existing {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    for (k, v) in fields {
        let take = match built_in {
            // A built-in keeps its own name and takes only these fields
            // (each sent one replaces the stored value whole; others keep
            // theirs); MySunset also its timer switches.
            Some(_) => {
                BUILT_IN_FIELDS.contains(&k.as_str())
                    || (id == "s4" && matches!(k.as_str(), "timerEnabled" | "myTimeEnabled"))
            }
            None => k != "runNow",
        };
        if take {
            scene.insert(k.clone(), v.clone());
        }
    }
    if let Some(a) = scene.get_mut("aircons") {
        normalize_fresh_air(a);
    }
    if let Some(default) = built_in {
        scene.insert("name".into(), Value::String(default.into()));
    }
    match scene.get("name") {
        Some(Value::String(n)) => {
            let clean = sanitize_name(n).map_err(|e| format!("scene name: {e}"))?;
            scene.insert("name".into(), Value::String(clean));
        }
        Some(_) => return Err("scene name must be a string".into()),
        None => return Err(format!("new scene {id} needs a name")),
    }
    scene.insert("id".into(), Value::String(id.clone()));
    let value = Value::Object(scene);
    if value.to_string().len() > MAX_SCENE_BYTES {
        return Err(format!("scene larger than {MAX_SCENE_BYTES} bytes"));
    }
    let new = !scenes.scenes.contains_key(&id);
    scenes.scenes.insert(id.clone(), value.clone());
    // Built-ins are never listed: the app draws them itself.
    if new && built_in.is_none() {
        scenes.scenes_order.push(id.clone());
    }
    log.push(format!(
        "scene {id} {}",
        if new { "added" } else { "updated" }
    ));
    let plan = Plan {
        app: Some(app),
        log,
        ..Plan::default()
    };
    if fields.get("runNow").and_then(Value::as_bool) == Some(true) {
        // Run the scene as just saved.
        let mut saved = st.clone();
        saved.app = plan.app.clone().expect("set above");
        let mut ran = run(&saved, &id, now)?;
        let mut log = plan.log;
        log.append(&mut ran.log);
        ran.log = log;
        if ran.app.is_none() {
            ran.app = plan.app;
        }
        return Ok(ran);
    }
    Ok(plan)
}

/// `GET /runScene?json="<id>"` (the id quoted, possibly escaped), or
/// `GET /runLightScene?json={scene}` (what the official app sends: the scene
/// object; only its `id` is used).
pub fn run_scene(query: &str, st: &BusState, now: Instant) -> Result<Plan, String> {
    let id = match crate::api::json_param(query) {
        Ok(Value::Object(m)) => m
            .get("id")
            .and_then(Value::as_str)
            .ok_or("scene id missing")?
            .to_string(),
        _ => crate::api::query_param(query, "json")
            .unwrap_or_default()
            .replace(['"', '\\'], ""),
    };
    let id = id.trim();
    run(st, id, now)
}

/// `GET /ductbridge/resetScene?id=s2`: reset a built-in scene to its
/// default (nothing set; running it does nothing). `s0` (MyUndo) is cleared.
/// Custom scenes are deleted with `setScene` and an empty name instead.
pub fn reset_scene(query: &str, st: &BusState) -> Result<Plan, String> {
    let id = crate::api::query_param(query, "id").unwrap_or_default();
    let id = id.trim();
    let name =
        built_in_name(id).ok_or_else(|| format!("{id:?} is not a built-in scene (s0-s4)"))?;
    let mut app = st.app.clone();
    if id == UNDO {
        app.scenes.scenes.remove(id);
    } else {
        app.scenes
            .scenes
            .insert(id.to_string(), default_built_in(id, name));
    }
    app.scenes.scenes_order.retain(|s| s != id);
    Ok(Plan {
        app: Some(app),
        log: vec![format!("built-in scene {id} ({name}) reset to default")],
        ..Plan::default()
    })
}

/// MyZone as the box reports it (0: none or not reported).
fn my_zone(st: &BusState) -> u8 {
    use crate::registers::SystemStatus;
    st.unit
        .and_then(|(t, u)| st.registers.get(&(t, u, SystemStatus::REG, 0)))
        .map_or(0, |r| r.payload[4])
}

/// Does zone `n` exist and have a temperature sensor, per the box?
fn zone_info(st: &BusState, n: u8) -> Option<bool> {
    let (t, u) = st.unit?;
    let r = st.registers.get(&(t, u, ZoneState::REG, n))?;
    Some(ZoneState::decode(r).ok()?.sensor_type > 0)
}

/// The `setAircon` request for a scene's aircon settings: only the fields
/// that change the system, and none the system cannot take.
fn scene_request(st: &BusState, scene: &Value) -> Result<(Value, Vec<String>), String> {
    let ac = scene
        .get("aircons")
        .and_then(|a| a.get("ac1"))
        .ok_or("scene has no aircon settings")?;
    let mut skipped = Vec::new();
    let mut info = Map::new();
    // MyZone cannot be switched off and its room cannot be closed (see
    // `api::set_aircon`): such settings are left out, not the whole scene.
    let current_my_zone = my_zone(st);
    if let Some(i) = ac.get("info").and_then(Value::as_object) {
        for k in [
            "state",
            "mode",
            "fan",
            "setTemp",
            "myZone",
            "freshAirStatus",
        ] {
            let Some(v) = i.get(k) else { continue };
            match k {
                "freshAirStatus" if v == "none" => continue,
                "fan" if v == "autoAA" && !st.offered.my_fan => {
                    skipped.push("fan autoAA (MyFan not offered)".into());
                    continue;
                }
                "fan" if v == "auto" && !st.auto_fan_ok() => {
                    skipped.push("fan auto (no automatic fan)".into());
                    continue;
                }
                "myZone" => {
                    let n = v.as_u64().unwrap_or(0) as u8;
                    if n > 0 && zone_info(st, n) != Some(true) {
                        skipped.push(format!("MyZone {n} (no sensor)"));
                        continue;
                    }
                    if n == 0 && current_my_zone != 0 {
                        skipped.push("MyZone off (it can only be moved)".into());
                        continue;
                    }
                }
                _ => {}
            }
            info.insert(k.to_string(), v.clone());
        }
    }
    let final_my_zone = info
        .get("myZone")
        .and_then(Value::as_u64)
        .map_or(current_my_zone, |n| n as u8);
    let mut zones = Map::new();
    if let Some(zs) = ac.get("zones").and_then(Value::as_object) {
        for (key, z) in zs {
            let Some(n) = key.strip_prefix('z').and_then(|n| n.parse::<u8>().ok()) else {
                continue;
            };
            let Some(sensor) = zone_info(st, n) else {
                skipped.push(format!("zone {n} (not on this system)"));
                continue;
            };
            let mut out = Map::new();
            for k in ["state", "value", "setTemp"] {
                let Some(v) = z.get(k) else { continue };
                if k == "setTemp" && !sensor {
                    continue;
                }
                if k == "state" && v == "close" && n != 0 && n == final_my_zone {
                    skipped.push(format!("closing zone {n} (it is MyZone)"));
                    continue;
                }
                out.insert(k.to_string(), v.clone());
            }
            if !out.is_empty() {
                zones.insert(format!("z{n:02}"), Value::Object(out));
            }
        }
    }
    let mut ac1 = Map::new();
    if !info.is_empty() {
        ac1.insert("info".into(), Value::Object(info));
    }
    if !zones.is_empty() {
        ac1.insert("zones".into(), Value::Object(zones));
    }
    if ac1.is_empty() {
        return Err("scene has no aircon settings ductbridge can apply".into());
    }
    Ok((serde_json::json!({ "ac1": ac1 }), skipped))
}

/// Apply scene-shaped aircon settings (`{"aircons":{"ac1":…}}`) through
/// `setAircon`, leaving out what the system cannot take (warned), and with
/// `undo` first save the current state into MyUndo. Shared by scenes and
/// events ([`crate::monitors`]); `what` names the source in the log.
pub(crate) fn apply(
    st: &BusState,
    what: &str,
    scene: &Value,
    undo: bool,
    now: Instant,
) -> Result<Plan, String> {
    let (req, skipped) = scene_request(st, scene)?;
    let mut plan = crate::api::set_aircon(&format!("json={req}"), st, now)?;
    plan.log.push(format!("{what} run"));
    for s in skipped {
        plan.warnings
            .push(format!("{what}: left out {s}: this system cannot take it"));
    }
    // MyUndo: what this run replaces, so it can be undone (hidden: built-ins
    // are never in scenesOrder).
    if undo {
        if let Some(snap) = snapshot(st) {
            let app = plan.app.get_or_insert_with(|| st.app.clone());
            app.scenes.scenes.insert(UNDO.into(), snap);
        }
    }
    Ok(plan)
}

/// Run a scene now: apply its aircon settings, and schedule its stop time.
pub fn run(st: &BusState, id: &str, now: Instant) -> Result<Plan, String> {
    let not_set_up = || {
        Ok(Plan {
            log: vec![format!(
                "built-in scene {id} ({}) is not set up: nothing to run",
                built_in_name(id).unwrap_or(id)
            )],
            ..Plan::default()
        })
    };
    let Some(scene) = st.app.scenes.scenes.get(id).cloned() else {
        if built_in_name(id).is_some() {
            return not_set_up();
        }
        return Err(format!("no scene {id:?}"));
    };
    // A built-in at its default (no aircon settings) does nothing, as on
    // the original.
    let empty = scene
        .get("aircons")
        .and_then(|a| a.get("ac1"))
        .is_none_or(|ac| ac.as_object().is_none_or(|m| m.is_empty()));
    if built_in_name(id).is_some() && empty {
        return not_set_up();
    }
    let name = scene.get("name").and_then(Value::as_str).unwrap_or(id);
    let mut plan = apply(st, &format!("scene {id} ({name})"), &scene, id != UNDO, now)?;
    let mut app = plan.app.take().unwrap_or_else(|| st.app.clone());
    if scene.get("airconStopTimeEnabled").and_then(Value::as_bool) == Some(true) {
        let stop = scene
            .get("airconStopTime")
            .and_then(Value::as_u64)
            .filter(|&m| m < 24 * 60)
            .map(|m| m as u16);
        match (stop, st.local) {
            (Some(stop), Some(l)) if stop > l.minute => {
                app.scene_stop = Some(stop);
                plan.log.push(format!(
                    "scene {id}: unit off at {:02}:{:02}",
                    stop / 60,
                    stop % 60
                ));
            }
            (Some(stop), Some(_)) => plan.log.push(format!(
                "scene {id}: stop time {:02}:{:02} already passed today; not scheduled (unverified)",
                stop / 60,
                stop % 60
            )),
            (Some(_), None) => plan
                .log
                .push(format!("scene {id}: stop time not scheduled (clock not synchronised)")),
            (None, _) => {}
        }
    }
    plan.app = Some(app);
    Ok(plan)
}

/// How long after its start time a scene may still start (the controller
/// evaluates every 30 s; this covers a short outage).
const START_WINDOW: u16 = 5;

/// Scene timers and the scheduled stop, for the controller to run every
/// evaluation. Uses `st.local`; does nothing while the clock is unknown.
pub fn tick(st: &BusState, now: Instant) -> Plan {
    let Some(l) = st.local else {
        return Plan::default();
    };
    let in_window = |m: u16| l.minute >= m && l.minute < m + START_WINDOW;
    // Scheduled stop.
    if let Some(stop) = st.app.scene_stop {
        if l.minute >= stop {
            let mut app = st.app.clone();
            app.scene_stop = None;
            if !in_window(stop) {
                return Plan {
                    app: Some(app),
                    log: vec!["scene stop time missed (ductbridge was not running)".into()],
                    ..Plan::default()
                };
            }
            let q = r#"json={"ac1":{"info":{"state":"off"}}}"#;
            return match crate::api::set_aircon(q, st, now) {
                Ok(mut p) => {
                    let mut a = p.app.take().unwrap_or(app);
                    a.scene_stop = None;
                    p.app = Some(a);
                    p.log.push("scene stop time: unit off".into());
                    p
                }
                Err(e) => Plan {
                    app: Some(app),
                    log: vec![format!("scene stop time: could not turn the unit off: {e}")],
                    ..Plan::default()
                },
            };
        }
    }
    // Scene timers, in the app's order; one per evaluation.
    for id in &st.app.scenes.scenes_order {
        let Some(scene) = st.app.scenes.scenes.get(id) else {
            continue;
        };
        if scene.get("timerEnabled").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let days = scene.get("activeDays").and_then(Value::as_u64).unwrap_or(0);
        let Some(start) = scene
            .get("startTime")
            .and_then(Value::as_u64)
            .filter(|&m| m < 24 * 60)
        else {
            continue;
        };
        if days >> l.weekday & 1 == 0
            || !in_window(start as u16)
            || st.app.scene_last_run.get(id) == Some(&l.day)
        {
            continue;
        }
        let mut plan = match run(st, id, now) {
            Ok(p) => p,
            Err(e) => Plan {
                app: Some(st.app.clone()),
                log: vec![format!("scene {id}: timer could not run it: {e}")],
                ..Plan::default()
            },
        };
        let app = plan.app.get_or_insert_with(|| st.app.clone());
        app.scene_last_run.insert(id.clone(), l.day);
        plan.log.push(format!("scene {id}: started by its timer"));
        return plan;
    }
    Plan::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{Bridge, TxMode};
    use crate::features::Local;
    use std::time::Instant;

    fn st() -> BusState {
        Bridge::new(TxMode::Active, Instant::now()).1.snapshot()
    }

    /// A ready system: on, cool, fan high, 24 °C; zone 1 without a sensor,
    /// zone 2 with one (see `api::tests::state`).
    fn ready() -> BusState {
        crate::api::tests::state()
    }

    #[test]
    fn a_scene_leaves_out_switching_myzone_off_and_closing_its_room() {
        let st = crate::api::tests::state_my_zone_2();
        let scene = serde_json::json!({"aircons":{"ac1":{
            "info":{"myZone":0,"setTemp":22},
            "zones":{"z01":{"state":"close"},"z02":{"state":"close"}}}}});
        let p = super::apply(&st, "scene t", &scene, false, Instant::now()).unwrap();
        let w = writes(&p);
        // Status written with MyZone still 2; zone 1 closed; zone 2 untouched.
        assert!(
            w.iter()
                .any(|r| r.starts_with("0701abcde05") && &r[19..21] == "02"),
            "{w:?}"
        );
        assert!(w.iter().any(|r| r.starts_with("0701abcde0301")), "{w:?}");
        assert!(!w.iter().any(|r| r.starts_with("0701abcde0302")), "{w:?}");
        assert_eq!(p.warnings.len(), 2, "{:?}", p.warnings);
    }

    fn local(minute: u16, weekday: u8, day: u32) -> Option<Local> {
        Some(Local {
            minute,
            weekday,
            day,
            unix: day as u64 * 86_400 + minute as u64 * 60,
        })
    }

    /// Records written by a plan, decoded per register.
    fn writes(p: &Plan) -> Vec<String> {
        p.writes.iter().map(|r| r.to_string()).collect()
    }

    fn q(json: &str) -> String {
        format!("json={json}")
    }

    /// Apply a setScene request to `s`, returning the new state.
    fn set(s: &BusState, json: &str) -> Result<BusState, String> {
        let p = set_scene(&q(json), s, Instant::now())?;
        let mut s = s.clone();
        s.app = p.app.unwrap();
        Ok(s)
    }

    /// A scene as the official app sends it (shape of a real tablet's).
    const MORNING: &str = r#"{"id":"s10001","name":"Morning","activeDays":30,
        "startTime":390,"timerEnabled":true,"airconStopTime":480,
        "airconStopTimeEnabled":true,"myTimeEnabled":false,
        "summary":"Days this scene will run:\nMonday","lights":{},"things":{},
        "monitors":{},"sonos":{},
        "aircons":{"ac1":{"info":{"state":"on","mode":"heat","fan":"low","setTemp":20.0},
        "zones":{"z01":{"state":"open","value":100,"setTemp":21.0}}}}}"#;

    #[test]
    fn add_edit_and_delete() {
        let s = set(&st(), MORNING).unwrap();
        let sc = &s.app.scenes;
        assert_eq!(sc.scenes_order, ["s10001"]);
        let m = &sc.scenes["s10001"];
        assert_eq!(m["name"], "Morning");
        assert_eq!(m["startTime"], 390);
        assert_eq!(m["aircons"]["ac1"]["info"]["mode"], "heat");
        // Untouched fields are kept.
        assert_eq!(m["sonos"], serde_json::json!({}));

        // Edit: only the fields sent change; the name is kept.
        let s = set(&s, r#"{"id":"s10001","startTime":405}"#).unwrap();
        let m = &s.app.scenes.scenes["s10001"];
        assert_eq!(
            (m["startTime"].as_u64(), m["name"].as_str()),
            (Some(405), Some("Morning"))
        );
        assert_eq!(m["activeDays"], 30);

        // A second scene goes after the first.
        let s = set(&s, r#"{"id":"s10002","name":"Weekend"}"#).unwrap();
        assert_eq!(s.app.scenes.scenes_order, ["s10001", "s10002"]);

        // Delete.
        let s = set(&s, r#"{"id":"s10001","name":""}"#).unwrap();
        assert_eq!(s.app.scenes.scenes_order, ["s10002"]);
        assert!(!s.app.scenes.scenes.contains_key("s10001"));
        // Again (a retried request): succeeds, nothing changes.
        let again = set(&s, r#"{"id":"s10001","name":""}"#).unwrap();
        assert_eq!(again.app.scenes, s.app.scenes);
    }

    #[test]
    fn bad_requests_are_refused() {
        for (json, why) in [
            (r#"{"name":"x"}"#, "id missing"),
            (r#"{"id":"x1","name":"x"}"#, "invalid"),
            (r#"{"id":"s 1","name":"x"}"#, "invalid"),
            (r#"{"id":"s5"}"#, "needs a name"),
            (r#"{"id":"s5","name":"   "}"#, "name"),
            (
                r#"{"id":"s5","name":"0123456789012345678901234567890123"}"#,
                "name",
            ),
            (r#"[1]"#, "object"),
        ] {
            let e = set(&st(), json).unwrap_err();
            assert!(e.contains(why), "{json}: {e}");
        }
        let mut s = st();
        for n in 0..MAX_SCENES {
            s = set(&s, &format!(r#"{{"id":"sc{n}","name":"n{n}"}}"#)).unwrap();
        }
        assert!(set(&s, r#"{"id":"sx","name":"one too many"}"#).is_err());
    }

    /// A scene for the ready system, as the official app would send it.
    const SCENE: &str = r#"{"id":"s10001","name":"Morning","timerEnabled":true,
        "startTime":390,"activeDays":30,"airconStopTimeEnabled":true,"airconStopTime":480,
        "lights":{},"sonos":{},
        "aircons":{"ac1":{"info":{"state":"on","mode":"heat","fan":"low","setTemp":20.0,
            "myZone":1,"freshAirStatus":"none","name":"Aircon","uid":"abcde"},
        "zones":{"z01":{"number":1,"state":"open","value":50,"setTemp":22.0,"motionConfig":0},
                 "z02":{"number":2,"state":"close","value":100,"setTemp":21.0,"tempSensorClash":false},
                 "z05":{"number":5,"state":"open","value":100,"setTemp":21.0}}}}}"#;

    fn with_scene(local: Option<Local>) -> BusState {
        let mut s = set(&ready(), SCENE).unwrap();
        s.local = local;
        s
    }

    #[test]
    fn running_applies_what_the_system_can_take() {
        let s = with_scene(local(400, 1, 100));
        let p = run(&s, "s10001", Instant::now()).unwrap();
        // Status: on, heat, fan low, 20 °C; MyZone left (zone 1 has no sensor).
        // Zone 1: open 50 % (no setpoint: no sensor). Zone 2: closed, 21 °C.
        assert_eq!(
            writes(&p),
            [
                "0701abcde0501020128000100",
                // Open 50 %; keeps the setpoint the box reports (24 °C).
                "0701abcde0301b20030000000",
                "0701abcde030264002a000000",
            ]
        );
        // Left-out settings are warnings, one each.
        assert!(p.warnings.iter().any(|l| l.contains("MyZone 1")));
        assert!(p.warnings.iter().any(|l| l.contains("zone 5")));
        assert!(p.log.iter().any(|l| l.contains("run")));
        // Stop time later today: scheduled.
        assert_eq!(p.app.unwrap().scene_stop, Some(480));
    }

    #[test]
    fn stop_time_is_only_scheduled_later_the_same_day() {
        let p = run(&with_scene(local(500, 1, 100)), "s10001", Instant::now()).unwrap();
        assert_eq!(p.app.as_ref().unwrap().scene_stop, None);
        assert!(p.log.iter().any(|l| l.contains("already passed")));
        let p = run(&with_scene(None), "s10001", Instant::now()).unwrap();
        assert_eq!(p.app.as_ref().unwrap().scene_stop, None);
        assert!(p.log.iter().any(|l| l.contains("not synchronised")));
    }

    #[test]
    fn run_scene_and_run_now() {
        let s = with_scene(local(400, 1, 100));
        // Quoted, escaped, bare or percent-encoded id.
        for id in [r#""s10001""#, r#"\"s10001\""#, "s10001", "%22s10001%22"] {
            let p = run_scene(&q(id), &s, Instant::now()).unwrap();
            assert_eq!(p.writes.len(), 3, "{id}");
        }
        assert!(run_scene(&q(r#""s9""#), &s, Instant::now())
            .unwrap_err()
            .contains("no scene"));
        // runNow saves and runs; runNow itself is not stored.
        let p = set_scene(
            &q(&SCENE.replace("\"id\"", "\"runNow\":true,\"id\"")),
            &ready(),
            Instant::now(),
        )
        .unwrap();
        assert_eq!(p.writes.len(), 3);
        let app = p.app.unwrap();
        assert!(app.scenes.scenes.contains_key("s10001"));
        assert!(!app.scenes.scenes["s10001"]
            .as_object()
            .unwrap()
            .contains_key("runNow"));
        // A scene with nothing to apply is refused, not run empty.
        let s = set(&ready(), r#"{"id":"s7","name":"empty"}"#).unwrap();
        assert!(run(&s, "s7", Instant::now()).is_err());
    }

    fn apply(s: &BusState, p: Plan) -> BusState {
        let mut s = s.clone();
        if let Some(a) = p.app {
            s.app = a;
        }
        s
    }

    #[test]
    fn timers_run_once_a_day_on_active_days() {
        let t = Instant::now();
        // Monday 06:32, day 100: due (activeDays 30 = Monday–Thursday).
        let s = with_scene(local(392, 1, 100));
        let p = tick(&s, t);
        assert_eq!(p.writes.len(), 3);
        assert!(p.log.iter().any(|l| l.contains("started by its timer")));
        let s = apply(&s, p);
        assert_eq!(s.app.scene_last_run["s10001"], 100);
        assert_eq!(s.app.scene_stop, Some(480));
        // Not again the same day.
        assert!(tick(&s, t).writes.is_empty());
        // Too late in the morning (window 5 minutes), wrong day, no clock.
        for l in [
            local(395, 2, 101),
            local(392, 0, 101),
            local(389, 2, 101),
            None,
        ] {
            let mut s2 = with_scene(l);
            s2.app.scene_last_run = s.app.scene_last_run.clone();
            assert!(tick(&s2, t).writes.is_empty(), "{l:?}");
        }
        // The next active day it runs again.
        let mut s2 = with_scene(local(390, 2, 101));
        s2.app.scene_last_run = s.app.scene_last_run.clone();
        assert_eq!(tick(&s2, t).writes.len(), 3);
        // Timer off: never.
        let mut s3 = with_scene(local(392, 1, 100));
        s3 = set(&s3, r#"{"id":"s10001","timerEnabled":false}"#).unwrap();
        s3.local = local(392, 1, 100);
        assert!(tick(&s3, t).writes.is_empty());
    }

    #[test]
    fn stop_time_turns_the_unit_off() {
        let t = Instant::now();
        let mut s = ready();
        s.app.scene_stop = Some(480);
        // Before: nothing.
        s.local = local(479, 1, 100);
        assert_eq!(tick(&s, t), Plan::default());
        // At the stop time: off (status on → off), stop cleared.
        s.local = local(480, 1, 100);
        let p = tick(&s, t);
        assert_eq!(writes(&p), ["0701abcde0500010330000100"]);
        assert_eq!(p.app.as_ref().unwrap().scene_stop, None);
        // Missed (ductbridge was down): cleared, nothing written.
        s.local = local(600, 1, 100);
        let p = tick(&s, t);
        assert!(p.writes.is_empty());
        assert_eq!(p.app.unwrap().scene_stop, None);
    }

    #[test]
    fn built_in_scenes() {
        let t = Instant::now();
        // Running an unstored built-in (the app always shows MyWelcome):
        // succeeds, does nothing.
        for id in ["s0", "s1", "s2", "s3", "s4"] {
            let p = run_scene(&q(&format!(r#"{{"id":"{id}"}}"#)), &ready(), t).unwrap();
            assert!(p.writes.is_empty() && p.app.is_none(), "{id}");
            assert!(p.log[0].contains("not set up"), "{id}");
        }
        // A custom id that is not stored is still an error.
        assert!(run_scene(&q(r#"{"id":"s99"}"#), &ready(), t).is_err());

        // Saving s2 stores it under its own name, never in scenesOrder.
        let s = set(
            &ready(),
            r#"{"id":"s2","aircons":{"ac1":{"info":{"state":"off"}}},"startTime":60,"lights":{"g1":1}}"#,
        )
        .unwrap();
        let s2 = &s.app.scenes.scenes["s2"];
        assert_eq!(s2["name"], "MyGoodbye");
        assert!(s.app.scenes.scenes_order.is_empty());
        // Only the built-in fields are taken: lights yes, startTime no.
        assert_eq!(s2["lights"]["g1"], 1);
        assert!(s2.get("startTime").is_none());
        // A field sent replaces the stored one whole; one not sent is kept.
        let s = set(
            &s,
            r#"{"id":"s2","aircons":{"ac1":{"info":{"fan":"low"}}}}"#,
        )
        .unwrap();
        let s2 = &s.app.scenes.scenes["s2"];
        assert_eq!(
            s2["aircons"],
            serde_json::json!({"ac1":{"info":{"fan":"low"}}})
        );
        assert_eq!(s2["lights"]["g1"], 1);
        // MySunset also takes its timer switches; the others do not.
        let s = set(
            &s,
            r#"{"id":"s4","timerEnabled":true,"myTimeEnabled":true}"#,
        )
        .unwrap();
        assert_eq!(s.app.scenes.scenes["s4"]["timerEnabled"], true);
        let s = set(&s, r#"{"id":"s1","timerEnabled":true}"#).unwrap();
        assert!(s.app.scenes.scenes["s1"].get("timerEnabled").is_none());
        assert!(s.app.scenes.scenes_order.is_empty());
        // Its own name is accepted; deleting or renaming is refused.
        assert!(set(&s, r#"{"id":"s2","name":"MyGoodbye"}"#).is_ok());
        let e = set(&s, r#"{"id":"s2","name":""}"#).unwrap_err();
        assert!(e.contains("cannot be deleted"), "{e}");
        let e = set(&s, r#"{"id":"s2","name":"Bye"}"#).unwrap_err();
        assert!(e.contains("cannot be renamed"), "{e}");
        // Running the stored s2 applies it.
        let p = run_scene(&q(r#"{"id":"s2","name":"MyGoodbye"}"#), &s, t).unwrap();
        assert_eq!(p.writes.len(), 1);
        // getSystemData: built-ins in scenes, never in scenesOrder.
        let d = crate::api::system_data(&s, &crate::api::ApiInfo::default(), t).unwrap();
        assert_eq!(d["myScenes"]["scenes"]["s2"]["name"], "MyGoodbye");
        assert_eq!(d["myScenes"]["scenesOrder"], serde_json::json!([]));
    }

    #[test]
    fn built_ins_can_be_reset_to_default() {
        let t = Instant::now();
        // s1–s4 exist from the start, at their defaults, hidden from the list.
        let fresh = ready();
        for (id, name) in [
            ("s1", "MyWelcome"),
            ("s2", "MyGoodbye"),
            ("s3", "MyEco"),
            ("s4", "MySunset"),
        ] {
            let sc = &fresh.app.scenes.scenes[id];
            assert_eq!(
                (sc["name"].as_str(), sc["aircons"].clone()),
                (Some(name), serde_json::json!({}))
            );
        }
        assert!(!fresh.app.scenes.scenes.contains_key("s0"));
        assert!(fresh.app.scenes.scenes_order.is_empty());

        let s = set(
            &fresh,
            r#"{"id":"s2","aircons":{"ac1":{"info":{"state":"off"}}}}"#,
        )
        .unwrap();
        assert_eq!(
            run_scene(&q(r#"{"id":"s2"}"#), &s, t).unwrap().writes.len(),
            1
        );
        let p = reset_scene("id=s2", &s).unwrap();
        let mut s2 = s.clone();
        s2.app = p.app.unwrap();
        assert_eq!(s2.app.scenes.scenes["s2"], fresh.app.scenes.scenes["s2"]);
        // Back to its default: running it does nothing.
        let p = run_scene(&q(r#"{"id":"s2"}"#), &s2, t).unwrap();
        assert!(p.writes.is_empty());
        assert!(p.log[0].contains("not set up"));
        // MyUndo is cleared.
        let mut s3 = s2.clone();
        s3.app
            .scenes
            .scenes
            .insert("s0".into(), serde_json::json!({"id":"s0","name":"MyUndo"}));
        let p = reset_scene("id=s0", &s3).unwrap();
        assert!(!p.app.unwrap().scenes.scenes.contains_key("s0"));
        // Custom or unknown ids: refused.
        let s4 = set(&fresh, r#"{"id":"s10001","name":"Mine"}"#).unwrap();
        assert!(reset_scene("id=s10001", &s4)
            .unwrap_err()
            .contains("not a built-in"));
        assert!(reset_scene("", &s4).is_err());
    }

    #[test]
    fn running_a_scene_saves_my_undo_first() {
        // MyUndo cannot be saved from outside.
        let e = set(
            &ready(),
            r#"{"id":"s0","aircons":{"ac1":{"info":{"state":"on"}}}}"#,
        )
        .unwrap_err();
        assert!(e.contains("cannot be saved"), "{e}");
        let t = Instant::now();
        let s = with_scene(local(400, 1, 100));
        let p = run(&s, "s10001", t).unwrap();
        let app = p.app.unwrap();
        // The state before the run (on, cool, fan high, 24 °C; zone 1 open
        // 100 % without a sensor; zone 2 closed 50 % at 24 °C).
        let undo = &app.scenes.scenes["s0"];
        assert_eq!(undo["name"], "MyUndo");
        let info = &undo["aircons"]["ac1"]["info"];
        assert_eq!(
            (
                info["state"].as_str(),
                info["mode"].as_str(),
                info["fan"].as_str()
            ),
            (Some("on"), Some("cool"), Some("high"))
        );
        assert_eq!(info["setTemp"], 24.0);
        let zones = &undo["aircons"]["ac1"]["zones"];
        assert_eq!(
            zones["z01"],
            serde_json::json!({"state":"open","value":100})
        );
        assert_eq!(zones["z02"]["state"], "close");
        assert_eq!(zones["z02"]["value"], 50);
        assert!(zones["z02"].get("setTemp").is_some());
        // Hidden from the list.
        assert!(!app.scenes.scenes_order.contains(&"s0".to_string()));
        // Running MyUndo restores it and does not overwrite itself.
        let mut s2 = s.clone();
        s2.app = app;
        let p = run(&s2, "s0", t).unwrap();
        assert!(!p.writes.is_empty());
        assert_eq!(
            p.app.unwrap().scenes.scenes["s0"],
            s2.app.scenes.scenes["s0"]
        );
        // No snapshot before the system has been read.
        let mut empty = st();
        empty.app = s.app.clone();
        assert!(snapshot(&empty).is_none());
    }

    #[test]
    fn aircons_are_format_checked_on_save() {
        for (aircons, bad) in [
            (r#"{"ac1":{"info":{"setTemp":40}}}"#, "setTemp"),
            (r#"{"ac1":{"info":{"mode":"turbo"}}}"#, "mode"),
            (r#"{"ac1":{"info":{"fan":3}}}"#, "fan"),
            (r#"{"ac1":{"info":{"myZone":11}}}"#, "myZone"),
            (r#"{"ac1":{"zones":{"z01":{"value":120}}}}"#, "value"),
            (r#"{"ac1":{"zones":{"z11":{"state":"open"}}}}"#, "z11"),
            (r#"{"ac1":{"zones":{"z01":{"state":"ajar"}}}}"#, "state"),
            (r#"[]"#, "object"),
        ] {
            let json = format!(r#"{{"id":"s9","name":"x","aircons":{aircons}}}"#);
            let e = set(&ready(), &json).unwrap_err();
            assert!(e.contains(bad), "{aircons}: {e}");
        }
        // Unknown fields are stored, not rejected (newer app versions).
        let s = set(
            &ready(),
            r#"{"id":"s9","name":"x","canMessages":"","futureField":{"a":1},
               "aircons":{"ac1":{"info":{"state":"on","newThing":1}}}}"#,
        )
        .unwrap();
        let sc = &s.app.scenes.scenes["s9"];
        assert_eq!(sc["futureField"]["a"], 1);
        assert_eq!(sc["canMessages"], "");
        assert_eq!(sc["aircons"]["ac1"]["info"]["newThing"], 1);
    }

    #[test]
    fn fresh_air_is_stored_as_fresh_air_status() {
        let s = set(
            &ready(),
            r#"{"id":"s9","name":"x","aircons":{"ac1":{"info":{"freshAir":"on"}}}}"#,
        )
        .unwrap();
        let info = &s.app.scenes.scenes["s9"]["aircons"]["ac1"]["info"];
        assert_eq!(info["freshAirStatus"], "on");
        assert!(info.get("freshAir").is_none());
    }

    #[test]
    fn normalize_repairs_a_loaded_file() {
        let mut sc = Scenes::default();
        sc.scenes
            .insert("s10".into(), serde_json::json!({"id":"s10","name":"a"}));
        sc.scenes.insert("bad".into(), serde_json::json!({}));
        sc.scenes
            .insert("s11".into(), serde_json::json!("not an object"));
        sc.scenes
            .insert("s12".into(), serde_json::json!({"id":"s12","name":"c"}));
        // A built-in listed by an older version: kept, but taken out of the list.
        sc.scenes.insert(
            "s2".into(),
            serde_json::json!({"id":"s2","name":"MyGoodbye"}),
        );
        sc.scenes_order = vec!["s9".into(), "s12".into(), "s12".into(), "s2".into()];
        let fixed = sc.normalize();
        assert_eq!(fixed.len(), 2);
        assert_eq!(sc.scenes_order, ["s12", "s10"]);
        // The listed built-in is kept; missing ones are added.
        assert_eq!(sc.scenes["s2"]["name"], "MyGoodbye");
        for id in ["s1", "s3", "s4"] {
            assert!(sc.scenes.contains_key(id), "{id}");
        }
    }
}
