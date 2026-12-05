//! Scenes (`myScenes`): saved aircon settings that apps can add, edit and
//! delete, kept in the tablet-side state file and reported in
//! `getSystemData`.
//!
//! Scenes are stored as the app sends them (the aircon settings, timers,
//! days, and any fields ductbridge does not use) and listed in
//! `scenesOrder`. Running a scene, and its timer, are not implemented yet:
//! `runScene` is refused and `runNow` is ignored, with a log line.
//!
//! Shapes follow observed behaviour of the original tablet: scenes keyed by
//! id (e.g. `s10001`), each with `id`, `name`, `summary`, `aircons`,
//! `timerEnabled`, `startTime` (minutes after midnight), `activeDays`
//! (bitmask, bit 0 = Sunday), `airconStopTimeEnabled`, `airconStopTime`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::bridge::{BusState, Plan};
use crate::state::sanitize_name;

/// Most scenes kept.
pub const MAX_SCENES: usize = 32;
/// Longest accepted scene id.
const MAX_ID: usize = 16;
/// Largest stored scene, as JSON.
const MAX_SCENE_BYTES: usize = 8 * 1024;

/// All scenes, as reported in `getSystemData.myScenes`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Scenes {
    pub scenes: BTreeMap<String, Value>,
    pub scenes_order: Vec<String>,
}

impl Scenes {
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
            let keep = self.scenes.contains_key(id) && !seen.contains(id);
            seen.push(id.clone());
            keep
        });
        for id in self.scenes.keys() {
            if !self.scenes_order.contains(id) {
                self.scenes_order.push(id.clone());
            }
        }
        fixed
    }
}

fn id_valid(id: &str) -> bool {
    id.starts_with('s')
        && id.len() <= MAX_ID
        && id.len() > 1
        && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// `GET /setScene?json={scene}`: add or update a scene by `id`, merging the
/// fields sent over the stored ones; `name: ""` deletes it.
pub fn set_scene(query: &str, st: &BusState) -> Result<Plan, String> {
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
    if name.and_then(Value::as_str) == Some("") {
        if scenes.scenes.remove(&id).is_none() {
            return Err(format!("no scene {id}"));
        }
        scenes.scenes_order.retain(|s| *s != id);
        log.push(format!("scene {id} deleted"));
        return Ok(Plan {
            app: Some(app),
            log,
            ..Plan::default()
        });
    }

    let existing = scenes.scenes.get(&id).cloned();
    if existing.is_none() && scenes.scenes.len() >= MAX_SCENES {
        return Err(format!("at most {MAX_SCENES} scenes"));
    }
    let mut scene: Map<String, Value> = match existing {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    for (k, v) in fields {
        if k != "runNow" {
            scene.insert(k.clone(), v.clone());
        }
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
    if new {
        scenes.scenes_order.push(id.clone());
    }
    log.push(format!(
        "scene {id} {}",
        if new { "added" } else { "updated" }
    ));
    if fields.get("runNow").and_then(Value::as_bool) == Some(true) {
        log.push(format!(
            "scene {id}: runNow ignored (running scenes is not supported yet)"
        ));
    }
    if value.get("timerEnabled").and_then(Value::as_bool) == Some(true) {
        log.push(format!(
            "scene {id}: timer stored but not run (scene timers are not supported yet)"
        ));
    }
    Ok(Plan {
        app: Some(app),
        log,
        ..Plan::default()
    })
}

/// `GET /runScene?json="<id>"`: not supported yet.
pub fn run_scene(query: &str, st: &BusState) -> Result<Plan, String> {
    let id = crate::api::query_param(query, "json")
        .unwrap_or_default()
        .replace(['"', '\\'], "");
    let id = id.trim();
    if !st.app.scenes.scenes.contains_key(id) {
        return Err(format!("no scene {id:?}"));
    }
    Err("running scenes is not supported yet".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{Bridge, TxMode};
    use std::time::Instant;

    fn st() -> BusState {
        Bridge::new(TxMode::Active, Instant::now()).1.snapshot()
    }

    fn q(json: &str) -> String {
        format!("json={json}")
    }

    /// Apply a setScene request to `s`, returning the new state.
    fn set(s: &BusState, json: &str) -> Result<BusState, String> {
        let p = set_scene(&q(json), s)?;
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
        assert!(set(&s, r#"{"id":"s10001","name":""}"#).is_err());
    }

    #[test]
    fn bad_requests_are_refused() {
        for (json, why) in [
            (r#"{"name":"x"}"#, "id missing"),
            (r#"{"id":"x1","name":"x"}"#, "invalid"),
            (r#"{"id":"s 1","name":"x"}"#, "invalid"),
            (r#"{"id":"s1"}"#, "needs a name"),
            (r#"{"id":"s1","name":"   "}"#, "name"),
            (
                r#"{"id":"s1","name":"0123456789012345678901234567890123"}"#,
                "name",
            ),
            (r#"[1]"#, "object"),
        ] {
            let e = set(&st(), json).unwrap_err();
            assert!(e.contains(why), "{json}: {e}");
        }
        let mut s = st();
        for n in 0..MAX_SCENES {
            s = set(&s, &format!(r#"{{"id":"s{n}","name":"n{n}"}}"#)).unwrap();
        }
        assert!(set(&s, r#"{"id":"sx","name":"one too many"}"#).is_err());
    }

    #[test]
    fn running_is_refused_and_logged() {
        let p = set_scene(
            &q(&MORNING.replace("\"id\"", "\"runNow\":true,\"id\"")),
            &st(),
        )
        .unwrap();
        assert!(p.log.iter().any(|l| l.contains("runNow ignored")));
        assert!(p.log.iter().any(|l| l.contains("timer stored but not run")));
        assert!(!p.app.as_ref().unwrap().scenes.scenes["s10001"]
            .as_object()
            .unwrap()
            .contains_key("runNow"));
        let mut s = st();
        s.app = p.app.unwrap();
        // Quoted, escaped or bare id.
        for id in [r#""s10001""#, r#"\"s10001\""#, "s10001", "%22s10001%22"] {
            let e = run_scene(&q(id), &s).unwrap_err();
            assert!(e.contains("not supported"), "{id}: {e}");
        }
        assert!(run_scene(&q(r#""s9""#), &s)
            .unwrap_err()
            .contains("no scene"));
    }

    #[test]
    fn normalize_repairs_a_loaded_file() {
        let mut sc = Scenes::default();
        sc.scenes
            .insert("s1".into(), serde_json::json!({"id":"s1","name":"a"}));
        sc.scenes.insert("bad".into(), serde_json::json!({}));
        sc.scenes
            .insert("s2".into(), serde_json::json!("not an object"));
        sc.scenes
            .insert("s3".into(), serde_json::json!({"id":"s3","name":"c"}));
        sc.scenes_order = vec!["s9".into(), "s3".into(), "s3".into()];
        let fixed = sc.normalize();
        assert_eq!(fixed.len(), 2);
        assert_eq!(sc.scenes_order, ["s3", "s1"]);
    }
}
