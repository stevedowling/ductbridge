//! ductbridge's own settings (MySleep$aver, MyFan, sensor diagnostics), for
//! the web and companion apps: `GET /ductbridge/settings` reads them and
//! `GET /ductbridge/setSettings?json={"mySleepSaver":{…},"myFan":{…},"diagnostics":{…}}`
//! changes them. Fields sent are merged over the stored ones; the change is
//! all-or-nothing and range-checked. Pure: state in, new state out.

use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

use crate::state::{parse_hhmm, AppState};

/// The settings as JSON.
pub fn get(app: &AppState) -> Value {
    json!({
        "mySleepSaver": app.sleep_saver,
        "myFan": app.my_fan,
        "diagnostics": app.diagnostics,
    })
}

/// Merge `patch`'s fields over `cur`, refusing unknown fields.
fn merge<T: Serialize + DeserializeOwned>(cur: &T, patch: &Value, what: &str) -> Result<T, String> {
    let patch = patch
        .as_object()
        .ok_or_else(|| format!("{what} must be an object"))?;
    let mut base = serde_json::to_value(cur).map_err(|e| e.to_string())?;
    let obj = base
        .as_object_mut()
        .expect("settings serialize to an object");
    for (k, v) in patch {
        if !obj.contains_key(k) {
            return Err(format!("unknown field {what}.{k}"));
        }
        obj.insert(k.clone(), v.clone());
    }
    serde_json::from_value(base).map_err(|e| format!("{what}: {e}"))
}

/// The state with the settings in `query`'s `json` changed, and log lines.
pub fn set(query: &str, app: &AppState) -> Result<(AppState, Vec<String>), String> {
    let v = crate::api::json_param(query)?;
    let obj = v.as_object().ok_or("settings must be an object")?;
    if obj.is_empty() {
        return Err("no settings sent".into());
    }
    let mut new = app.clone();
    for (k, val) in obj {
        match k.as_str() {
            "mySleepSaver" => {
                for t in ["start", "end"] {
                    if let Some(s) = val.get(t) {
                        if s.as_str().and_then(parse_hhmm).is_none() {
                            return Err(format!("mySleepSaver.{t} must be \"HH:MM\""));
                        }
                    }
                }
                if let Some(rooms) = val.get("rooms").and_then(Value::as_object) {
                    for (n, r) in rooms {
                        for f in r.as_object().into_iter().flat_map(|o| o.keys()) {
                            if !["ignore", "coolEnough", "tooWarm"].contains(&f.as_str()) {
                                return Err(format!("unknown field mySleepSaver.rooms.{n}.{f}"));
                            }
                        }
                    }
                }
                let s = merge(&app.sleep_saver, val, k)?;
                if !s.valid() {
                    return Err("mySleepSaver out of range: start and end must differ; \
                         coolEnough 0–5 °C, below tooWarm 0.5–5 °C (also per room); \
                         rooms 1–10; minSwitchMinutes ≤ 240"
                        .into());
                }
                new.sleep_saver = s;
            }
            "myFan" => {
                let f = merge(&app.my_fan, val, k)?;
                if !f.valid() {
                    return Err("myFan out of range: band 0.1–10 °C; minOpen, lowMax, \
                         mediumMax 0–100 with lowMax < mediumMax; hysteresis 0–20; \
                         worstMedium ≤ worstHigh, 0–10 °C; weights 0–100 for rooms \
                         1–10; weightLowMax ≤ weightMediumMax, 0–1000"
                        .into());
                }
                new.my_fan = f;
            }
            "diagnostics" => {
                let d = merge(&app.diagnostics, val, k)?;
                if !d.valid() {
                    return Err("diagnostics out of range: missingHours 0.5–72".into());
                }
                new.diagnostics = d;
            }
            _ => return Err(format!("unknown settings section {k:?}")),
        }
    }
    let mut log = Vec::new();
    if new.sleep_saver != app.sleep_saver {
        log.push(format!(
            "settings: MySleep$aver now {}",
            json!(new.sleep_saver)
        ));
    }
    if new.my_fan != app.my_fan {
        log.push(format!("settings: MyFan now {}", json!(new.my_fan)));
    }
    if new.diagnostics != app.diagnostics {
        log.push(format!(
            "settings: diagnostics now {}",
            json!(new.diagnostics)
        ));
    }
    Ok((new, log))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::NightMode;

    fn q(json: &str) -> String {
        format!("json={json}")
    }

    #[test]
    fn reports_defaults_in_web_friendly_form() {
        let v = get(&AppState::default());
        assert_eq!(v["mySleepSaver"]["start"], "22:00");
        assert_eq!(v["mySleepSaver"]["end"], "06:00");
        assert_eq!(v["mySleepSaver"]["nightMode"], "vent");
        assert_eq!(v["mySleepSaver"]["coolEnough"], 0.5);
        assert_eq!(v["mySleepSaver"]["tooWarm"], 1.5);
        assert_eq!(v["mySleepSaver"]["minSwitchMinutes"], 20);
        assert_eq!(v["myFan"]["band"], 1.0);
        assert_eq!(v["diagnostics"]["missingHours"], 6.0);
    }

    #[test]
    fn diagnostics_hours_are_range_checked() {
        let app = AppState::default();
        let (new, log) = set(&q(r#"{"diagnostics":{"missingHours":12}}"#), &app).unwrap();
        assert_eq!(new.diagnostics.missing_hours, 12.0);
        assert_eq!(log.len(), 1);
        for bad in [
            r#"{"diagnostics":{"missingHours":0.1}}"#,
            r#"{"diagnostics":{"missingHours":100}}"#,
            r#"{"diagnostics":{"other":1}}"#,
        ] {
            assert!(set(&q(bad), &app).is_err(), "{bad}");
        }
    }

    #[test]
    fn merges_partial_changes() {
        let app = AppState::default();
        let (new, log) = set(
            &q(r#"{"mySleepSaver":{"start":"23:30","nightMode":"lowFan"},"myFan":{"band":2}}"#),
            &app,
        )
        .unwrap();
        assert_eq!(new.sleep_saver.start, 23 * 60 + 30);
        assert_eq!(new.sleep_saver.end, 6 * 60, "kept");
        assert_eq!(new.sleep_saver.night_mode, NightMode::LowFan);
        assert_eq!(new.my_fan.band, 2.0);
        let (w, _) = set(
            &q(r#"{"myFan":{"weights":{"1":60,"2":15},"weightLowMax":25,"weightMediumMax":50,"weightByDamper":true}}"#),
            &new,
        )
        .unwrap();
        assert_eq!((w.my_fan.weight(2), w.my_fan.weight(3)), (15.0, 100.0));
        assert!(w.my_fan.weight_by_damper);
        assert_eq!(get(&w)["myFan"]["weights"]["1"], 60.0);
        assert_eq!(log.len(), 2);
        // Percent-encoded works too; nothing changed → no log.
        let (same, log) = set("json=%7B%22myFan%22%3A%7B%22band%22%3A2%7D%7D", &new).unwrap();
        assert_eq!(same, new);
        assert!(log.is_empty());
    }

    #[test]
    fn room_overrides_replace_the_map_and_round_trip() {
        let (new, _) = set(
            &q(r#"{"mySleepSaver":{"rooms":{"3":{"tooWarm":1.0},"1":{"ignore":true}}}}"#),
            &AppState::default(),
        )
        .unwrap();
        let c = &new.sleep_saver;
        assert_eq!(c.too_warm_for(3), 1.0);
        assert_eq!(c.too_warm_for(2), 1.5);
        assert_eq!(c.cool_enough_for(3), 0.5);
        assert!(!c.counts(1) && c.counts(3));
        let v = get(&new);
        assert_eq!(
            v["mySleepSaver"]["rooms"]["3"],
            json!({"ignore": false, "tooWarm": 1.0})
        );
        let (new, _) = set(&q(r#"{"mySleepSaver":{"rooms":{}}}"#), &new).unwrap();
        assert!(new.sleep_saver.rooms.is_empty());
    }

    #[test]
    fn refuses_bad_input_as_a_whole() {
        let app = AppState::default();
        for (json, why) in [
            (r#"{"mySleepSaver":{"start":"25:00"}}"#, "HH:MM"),
            (r#"{"mySleepSaver":{"start":2200}}"#, "HH:MM"),
            (r#"{"mySleepSaver":{"start":"06:00"}}"#, "out of range"),
            (
                r#"{"mySleepSaver":{"coolEnough":2,"tooWarm":1}}"#,
                "out of range",
            ),
            (r#"{"mySleepSaver":{"nightMode":"off"}}"#, "mySleepSaver"),
            (r#"{"mySleepSaver":{"bogus":1}}"#, "unknown field"),
            (
                r#"{"mySleepSaver":{"rooms":{"11":{"ignore":true}}}}"#,
                "out of range",
            ),
            (
                r#"{"mySleepSaver":{"rooms":{"3":{"tooWarm":0.4}}}}"#,
                "out of range",
            ),
            (
                r#"{"mySleepSaver":{"rooms":{"3":{"coolEnough":2}}}}"#,
                "out of range",
            ),
            (r#"{"mySleepSaver":{"rooms":{"x":{}}}}"#, "mySleepSaver"),
            (
                r#"{"mySleepSaver":{"rooms":{"3":{"hot":1}}}}"#,
                "mySleepSaver",
            ),
            (r#"{"myFan":{"lowMax":80}}"#, "out of range"),
            (r#"{"myFan":{"weights":{"11":50}}}"#, "out of range"),
            (r#"{"myFan":{"weightLowMax":30}}"#, "out of range"),
            (
                r#"{"myFan":{"band":1.5},"other":{}}"#,
                "unknown settings section",
            ),
            (r#"{}"#, "no settings"),
            (r#"[1]"#, "object"),
        ] {
            let e = set(&q(json), &app).unwrap_err();
            assert!(e.contains(why), "{json}: {e}");
        }
    }

    #[test]
    fn a_bad_time_in_the_state_file_resets_only_these_settings() {
        let app = AppState {
            my_fan_enabled: true,
            ..AppState::default()
        };
        let mut v = serde_json::to_value(&app).unwrap();
        v["sleepSaver"]["start"] = json!("nonsense");
        let mut back: AppState = serde_json::from_value(v).unwrap();
        assert!(back.my_fan_enabled);
        let fixed = back.normalize();
        assert!(
            fixed.iter().any(|f| f.contains("MySleep$aver")),
            "{fixed:?}"
        );
        assert_eq!(back.sleep_saver.start, 22 * 60);
    }
}
