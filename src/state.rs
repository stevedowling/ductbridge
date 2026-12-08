//! Tablet-side state that is not on the bus, persisted across restarts:
//! names, on/off timers, and the climate control / MyAuto / quiet night
//! features (flags, targets, quiet night's saved settings).
//!
//! The file is JSON, written atomically (temp file + rename). A missing or
//! corrupt file gives defaults and a warning, never a crash.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Longest accepted name, in characters.
pub const MAX_NAME: usize = 32;
/// Longest on/off timer, in minutes (12 h, as Home Assistant clamps it).
pub const MAX_TIMER_MINUTES: u32 = 720;

pub const DEFAULT_COOL_TARGET: f32 = 24.0;
pub const DEFAULT_HEAT_TARGET: f32 = 20.0;

/// Names set by clients. They override the names in the config file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Names {
    pub system: Option<String>,
    pub aircon: Option<String>,
    /// Zone number → name.
    pub zones: BTreeMap<u8, String>,
}

/// Settings quiet night replaced, restored when it ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    /// Register 05 payload when quiet night started.
    pub status: [u8; 7],
    /// Register 03 payload of each zone when quiet night started.
    pub zones: Vec<(u8, [u8; 7])>,
}

/// One register change a quiet-night transition (start or end) is waiting
/// to see reflected by the control box.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub register: u8,
    /// Zone number for register 03, else 0.
    pub zone: u8,
    /// The payload written.
    pub target: [u8; 7],
    /// The payload it replaced. A dropped write is only reissued while the
    /// register still shows this, so a user's later change is never undone.
    pub from: [u8; 7],
}

/// A quiet-night start or end still being carried out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transition {
    pub steps: Vec<Step>,
    /// Evaluations so far; given up after a limit.
    pub attempts: u32,
    /// Ending quiet night (restoring), else starting it.
    #[serde(default)]
    pub restore: bool,
}

/// MyFan's tuning (see [`crate::features::my_fan_speed`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MyFanSettings {
    /// °C from setpoint at which a sensor zone wants full air.
    pub band: f32,
    /// Air demand (0–100) of a sensor zone just past its setpoint.
    pub min_open: f32,
    /// Average demand up to which the fan is low.
    pub low_max: f32,
    /// Average demand up to which the fan is medium (above: high).
    pub medium_max: f32,
    /// Margin around `low_max` / `medium_max` against flipping.
    pub hysteresis: f32,
    /// °C off for the worst open sensor zone to force high.
    pub worst_high: f32,
    /// °C off for the worst open sensor zone to force at least medium.
    pub worst_medium: f32,
    /// Room weights (zone number → 0–100; a zone not listed weighs 100).
    /// The open rooms' total caps the speed (`weight_low_max`,
    /// `weight_medium_max`), so a small room alone cannot run it on high.
    pub weights: BTreeMap<u8, f32>,
    /// Total weight of the open rooms up to which the fan stays low.
    pub weight_low_max: f32,
    /// Total weight up to which the fan stays at most medium (0 with
    /// `weight_low_max` 0: no cap while any weighted room is open).
    pub weight_medium_max: f32,
    /// Count a zone without a sensor by its damper percent (a zone at 50 %
    /// counts half its weight); else every open room counts fully.
    pub weight_by_damper: bool,
}

impl Default for MyFanSettings {
    fn default() -> Self {
        MyFanSettings {
            band: 1.0,
            min_open: 30.0,
            low_max: 50.0,
            medium_max: 75.0,
            hysteresis: 5.0,
            worst_high: 1.5,
            worst_medium: 0.5,
            weights: BTreeMap::new(),
            weight_low_max: 0.0,
            weight_medium_max: 0.0,
            weight_by_damper: false,
        }
    }
}

impl MyFanSettings {
    /// Are the settings usable (ranges and order)?
    pub fn valid(&self) -> bool {
        let r = |v: f32, lo: f32, hi: f32| v.is_finite() && (lo..=hi).contains(&v);
        r(self.band, 0.1, 10.0)
            && r(self.min_open, 0.0, 100.0)
            && r(self.low_max, 0.0, 100.0)
            && r(self.medium_max, 0.0, 100.0)
            && self.low_max < self.medium_max
            && r(self.hysteresis, 0.0, 20.0)
            && r(self.worst_medium, 0.0, 10.0)
            && r(self.worst_high, 0.0, 10.0)
            && self.worst_medium <= self.worst_high
            && r(self.weight_low_max, 0.0, 1000.0)
            && r(self.weight_medium_max, 0.0, 1000.0)
            && self.weight_low_max <= self.weight_medium_max
            && self
                .weights
                .iter()
                .all(|(n, w)| (1..=crate::registers::MAX_ZONES).contains(n) && r(*w, 0.0, 100.0))
    }

    /// Zone `n`'s weight (100 when not set).
    pub fn weight(&self, n: u8) -> f32 {
        self.weights.get(&n).copied().unwrap_or(100.0)
    }
}

/// Zone sensor diagnostics settings (see [`crate::diagnostics`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DiagnosticsSettings {
    /// Hours a sensor zone's temperature and RF strength may stay unchanged
    /// (while other zones' change) before it is flagged "may be missing".
    pub missing_hours: f32,
}

impl Default for DiagnosticsSettings {
    fn default() -> Self {
        DiagnosticsSettings { missing_hours: 6.0 }
    }
}

impl DiagnosticsSettings {
    /// 0.5–72 hours.
    pub fn valid(&self) -> bool {
        self.missing_hours.is_finite() && (0.5..=72.0).contains(&self.missing_hours)
    }

    pub fn missing_after(&self) -> std::time::Duration {
        std::time::Duration::from_secs_f32(self.missing_hours * 3600.0)
    }
}

/// What MySleep$aver (quiet night) does overnight.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NightMode {
    /// Fan only: mode vent, sensor zones 16 °C, open percent zones 100 %.
    #[default]
    Vent,
    /// Keep cooling with the fan on low.
    LowFan,
}

/// MySleep$aver's settings (see `features::quiet_night`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SleepSaverSettings {
    /// Window start, local minutes after midnight ("HH:MM" in JSON).
    #[serde(with = "hhmm")]
    pub start: u16,
    /// Window end (may be before `start`: the window crosses midnight).
    #[serde(with = "hhmm")]
    pub end: u16,
    pub night_mode: NightMode,
    /// Start only once every open sensor zone is within this many °C
    /// above its setpoint.
    pub cool_enough: f32,
    /// Resume cooling when an open sensor zone is this many °C above the
    /// setpoint it had before the night started.
    pub too_warm: f32,
    /// Minimum minutes between switching to the night mode and back.
    pub min_switch_minutes: u16,
    /// Per-zone overrides (zone number → settings), e.g. bedrooms with a
    /// smaller `too_warm`, living rooms ignored at night.
    pub rooms: BTreeMap<u8, RoomSettings>,
}

/// One zone's MySleep$aver overrides; unset margins use the defaults.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RoomSettings {
    /// Not counted at night: neither delays the start nor resumes cooling.
    pub ignore: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cool_enough: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub too_warm: Option<f32>,
}

impl Default for SleepSaverSettings {
    fn default() -> Self {
        SleepSaverSettings {
            start: 22 * 60,
            end: 6 * 60,
            night_mode: NightMode::Vent,
            cool_enough: 0.5,
            too_warm: 1.5,
            min_switch_minutes: 20,
            rooms: BTreeMap::new(),
        }
    }
}

impl SleepSaverSettings {
    /// Are the settings usable (ranges and order)?
    pub fn valid(&self) -> bool {
        let r = |v: f32, lo: f32, hi: f32| v.is_finite() && (lo..=hi).contains(&v);
        self.start < 24 * 60
            && self.end < 24 * 60
            && self.start != self.end
            && r(self.cool_enough, 0.0, 5.0)
            && r(self.too_warm, 0.5, 5.0)
            && self.min_switch_minutes <= 240
            && (0..=crate::registers::MAX_ZONES).all(|n| {
                let (c, w) = (self.cool_enough_for(n), self.too_warm_for(n));
                r(c, 0.0, 5.0) && r(w, 0.5, 5.0) && c < w
            })
            && self
                .rooms
                .keys()
                .all(|n| (1..=crate::registers::MAX_ZONES).contains(n))
    }

    /// Is zone `n` counted at night?
    pub fn counts(&self, n: u8) -> bool {
        !self.rooms.get(&n).is_some_and(|r| r.ignore)
    }

    /// Zone `n`'s cool-enough margin (its override, else the default).
    pub fn cool_enough_for(&self, n: u8) -> f32 {
        self.rooms
            .get(&n)
            .and_then(|r| r.cool_enough)
            .unwrap_or(self.cool_enough)
    }

    /// Zone `n`'s too-warm margin (its override, else the default).
    pub fn too_warm_for(&self, n: u8) -> f32 {
        self.rooms
            .get(&n)
            .and_then(|r| r.too_warm)
            .unwrap_or(self.too_warm)
    }

    /// Is local `minute` inside the window?
    pub fn in_window(&self, minute: u16) -> bool {
        if self.start < self.end {
            (self.start..self.end).contains(&minute)
        } else {
            !(self.end..self.start).contains(&minute)
        }
    }
}

/// Minutes after midnight as "HH:MM".
pub fn format_hhmm(m: u16) -> String {
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// "HH:MM" (or "H:MM") to minutes after midnight.
pub fn parse_hhmm(s: &str) -> Option<u16> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60 && s.trim().len() <= 5).then_some(h * 60 + m)
}

mod hhmm {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(m: &u16, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::format_hhmm(*m))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
        // Lenient, so one bad value does not discard the whole state file:
        // an unreadable time fails `valid()` and is reset on load.
        let s = String::deserialize(d)?;
        Ok(super::parse_hhmm(&s).unwrap_or(u16::MAX))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppState {
    pub names: Names,
    /// Minutes until the unit is turned on; 0 = off.
    pub count_down_to_on: u32,
    /// Minutes until the unit is turned off; 0 = off.
    pub count_down_to_off: u32,
    /// Bumped on every client assignment of the on timer (even to the same
    /// value), so its minute restarts from that moment.
    pub count_down_to_on_gen: u32,
    /// Same for the off timer.
    pub count_down_to_off_gen: u32,
    pub climate_control_enabled: bool,
    pub my_auto_enabled: bool,
    /// The client selected mode "myauto".
    pub my_auto_selected: bool,
    /// MyAuto's current sub-mode: cooling (else heating).
    pub my_auto_cooling: bool,
    pub my_auto_cool_target: f32,
    pub my_auto_heat_target: f32,
    pub quiet_night_enabled: bool,
    pub quiet_night_running: bool,
    pub quiet_night_saved: Option<Saved>,
    /// Quiet night start/end writes not yet reflected by the control box.
    pub quiet_night_transition: Option<Transition>,
    /// Scenes added and edited from apps.
    pub scenes: crate::scenes::Scenes,
    /// MyFan switched on in the app's options (`aaAutoFanModeEnabled`).
    pub my_fan_enabled: bool,
    /// MyFan selected as the fan (`fan: "autoAA"`); ductbridge picks the
    /// speed the box gets.
    pub my_fan_selected: bool,
    /// MyFan's tuning.
    pub my_fan: MyFanSettings,
    /// MySleep$aver's settings.
    pub sleep_saver: SleepSaverSettings,
    /// Zone sensor diagnostics settings.
    pub diagnostics: DiagnosticsSettings,
    /// Local time (days × 1440 + minute) quiet night last switched to its
    /// night mode or back to cooling; cleared when the night ends.
    pub quiet_night_switched: Option<u32>,
    /// Turn the unit off at this local minute today (a scene's stop time).
    pub scene_stop: Option<u16>,
    /// Scene id → local day it last ran on its timer (once a day).
    pub scene_last_run: BTreeMap<String, u32>,
    /// Zone → uid (6 lowercase hex digits) of the wireless sensor ductbridge
    /// paired to it (register boxes; the box cannot report it back).
    pub paired_sensors: BTreeMap<u8, String>,
    /// Events (`myMonitors`) added and edited from apps.
    pub monitors: crate::monitors::Monitors,
    /// Events whose trigger is true and has fired: id → local day the
    /// window it fired in started (edge-triggered once per window).
    pub monitor_active: BTreeMap<String, u32>,
}

impl Default for AppState {
    fn default() -> Self {
        AppState {
            names: Names::default(),
            count_down_to_on: 0,
            count_down_to_off: 0,
            count_down_to_on_gen: 0,
            count_down_to_off_gen: 0,
            climate_control_enabled: false,
            my_auto_enabled: false,
            my_auto_selected: false,
            my_auto_cooling: true,
            my_auto_cool_target: DEFAULT_COOL_TARGET,
            my_auto_heat_target: DEFAULT_HEAT_TARGET,
            quiet_night_enabled: false,
            quiet_night_running: false,
            quiet_night_saved: None,
            quiet_night_transition: None,
            scenes: crate::scenes::Scenes::default(),
            my_fan_enabled: false,
            my_fan_selected: false,
            my_fan: MyFanSettings::default(),
            sleep_saver: SleepSaverSettings::default(),
            diagnostics: DiagnosticsSettings::default(),
            quiet_night_switched: None,
            scene_stop: None,
            scene_last_run: BTreeMap::new(),
            paired_sensors: BTreeMap::new(),
            monitors: crate::monitors::Monitors::default(),
            monitor_active: BTreeMap::new(),
        }
    }
}

/// Is a saved or target payload in range for its register?
fn payload_valid(register: u8, payload: [u8; 7]) -> bool {
    use crate::record::{Record, DEST_CB};
    use crate::registers::{SystemStatus, ZoneState};
    let r = Record {
        unit_type: crate::record::UNIT_AIRCON,
        dest: DEST_CB,
        uid: 0,
        register,
        payload,
    };
    match register {
        SystemStatus::REG => SystemStatus::decode(&r).is_ok(),
        ZoneState::REG => ZoneState::decode(&r).is_ok(),
        _ => false,
    }
}

/// MyAuto targets: cool 20–32 °C, heat 16–28 °C, cool at least 4 °C above heat.
pub fn targets_valid(cool: f32, heat: f32) -> bool {
    (20.0..=32.0).contains(&cool) && (16.0..=28.0).contains(&heat) && cool - heat >= 4.0
}

/// Strip control characters and surrounding spaces; 1–[`MAX_NAME`] chars.
pub fn sanitize_name(s: &str) -> Result<String, String> {
    let clean: String = s.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim();
    if clean.is_empty() {
        return Err("name must not be empty".into());
    }
    if clean.chars().count() > MAX_NAME {
        return Err(format!("name longer than {MAX_NAME} characters"));
    }
    Ok(clean.to_string())
}

impl AppState {
    /// Repair anything out of range (e.g. a hand-edited file): reset invalid
    /// MyAuto targets to cool 24 / heat 20, cap timers, drop bad names.
    /// Returns what was repaired.
    pub fn normalize(&mut self) -> Vec<String> {
        let mut fixed = self.scenes.normalize();
        fixed.extend(self.monitors.normalize());
        let monitors = &self.monitors.monitors;
        self.monitor_active
            .retain(|id, _| monitors.contains_key(id));
        if !self.my_fan.valid() {
            fixed.push("MyFan settings invalid; reset to defaults".into());
            self.my_fan = MyFanSettings::default();
        }
        if !self.diagnostics.valid() {
            fixed.push("diagnostics settings invalid; reset to defaults".into());
            self.diagnostics = DiagnosticsSettings::default();
        }
        if !self.sleep_saver.valid() {
            fixed.push("MySleep$aver settings invalid; reset to defaults".into());
            self.sleep_saver = SleepSaverSettings::default();
        }
        if !targets_valid(self.my_auto_cool_target, self.my_auto_heat_target) {
            fixed.push(format!(
                "MyAuto targets cool {} / heat {} invalid; reset to {DEFAULT_COOL_TARGET} / {DEFAULT_HEAT_TARGET}",
                self.my_auto_cool_target, self.my_auto_heat_target
            ));
            self.my_auto_cool_target = DEFAULT_COOL_TARGET;
            self.my_auto_heat_target = DEFAULT_HEAT_TARGET;
        }
        for t in [&mut self.count_down_to_on, &mut self.count_down_to_off] {
            if *t > MAX_TIMER_MINUTES {
                fixed.push(format!("timer {t} capped to {MAX_TIMER_MINUTES} minutes"));
                *t = MAX_TIMER_MINUTES;
            }
        }
        let fix = |n: &mut Option<String>, fixed: &mut Vec<String>| {
            if let Some(s) = n.as_deref() {
                match sanitize_name(s) {
                    Ok(c) => *n = Some(c),
                    Err(e) => {
                        fixed.push(format!("dropped name {s:?}: {e}"));
                        *n = None;
                    }
                }
            }
        };
        fix(&mut self.names.system, &mut fixed);
        fix(&mut self.names.aircon, &mut fixed);
        let zones = std::mem::take(&mut self.names.zones);
        for (n, s) in zones {
            match sanitize_name(&s) {
                Ok(c) if (1..=crate::registers::MAX_ZONES).contains(&n) => {
                    self.names.zones.insert(n, c);
                }
                _ => fixed.push(format!("dropped zone {n} name {s:?}")),
            }
        }
        self.paired_sensors.retain(|z, uid| {
            let ok = (1..=crate::registers::MAX_ZONES).contains(z)
                && uid.len() == 6
                && uid
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && uid != "000000";
            if !ok {
                fixed.push(format!("dropped paired sensor {uid:?} for zone {z}"));
            }
            ok
        });
        // Never restore or reissue out-of-range bytes onto the bus.
        if let Some(saved) = &self.quiet_night_saved {
            let ok = payload_valid(crate::registers::SystemStatus::REG, saved.status)
                && saved.zones.iter().all(|(n, p)| {
                    p[0] == *n && payload_valid(crate::registers::ZoneState::REG, *p)
                });
            if !ok {
                fixed.push("quiet night saved settings out of range; discarded".into());
                self.quiet_night_saved = None;
            }
        }
        if let Some(t) = &self.quiet_night_transition {
            // Payloads in range, and the step's zone consistent with them:
            // a zone step must name the zone both payloads are for.
            let ok = t.steps.iter().all(|s| {
                let zone_ok = match s.register {
                    crate::registers::SystemStatus::REG => s.zone == 0,
                    _ => s.target[0] == s.zone && s.from[0] == s.zone,
                };
                zone_ok && payload_valid(s.register, s.target) && payload_valid(s.register, s.from)
            });
            if !ok {
                fixed.push("quiet night transition out of range; discarded".into());
                self.quiet_night_transition = None;
            }
        }
        if self.quiet_night_running && self.quiet_night_saved.is_none() {
            fixed.push("quiet night marked running without saved settings; cleared".into());
            self.quiet_night_running = false;
        }
        // A start transition only makes sense while quiet night is running
        // with settings to restore later.
        if self
            .quiet_night_transition
            .as_ref()
            .is_some_and(|t| !t.restore)
            && !(self.quiet_night_running && self.quiet_night_saved.is_some())
        {
            fixed.push("quiet night start transition without running state; discarded".into());
            self.quiet_night_transition = None;
        }
        fixed
    }

    /// Parse a state file's contents. Errors describe why it was unusable.
    pub fn from_json(text: &str) -> Result<(AppState, Vec<String>), String> {
        let mut s: AppState = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let fixed = s.normalize();
        Ok((s, fixed))
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("state serializes")
    }
}

/// Load the state file. Missing → defaults; unreadable or corrupt →
/// defaults plus a warning. The second value lists warnings to log.
pub fn load(path: &Path) -> (AppState, Vec<String>) {
    match std::fs::read_to_string(path) {
        Ok(text) => match AppState::from_json(&text) {
            Ok((s, fixed)) => (s, fixed),
            Err(e) => (
                AppState::default(),
                vec![format!(
                    "{}: corrupt state file ({e}); starting with defaults",
                    path.display()
                )],
            ),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => (AppState::default(), Vec::new()),
        Err(e) => (
            AppState::default(),
            vec![format!(
                "{}: cannot read state file ({e}); starting with defaults",
                path.display()
            )],
        ),
    }
}

/// Write the state file atomically: a temp file in the same directory,
/// synced, then renamed over the old one.
pub fn save(path: &Path, state: &AppState) -> io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(state.to_json().as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("ductbridge-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn bad_paired_sensors_are_dropped_on_load() {
        let mut s = AppState::default();
        for (z, u) in [
            (1, "01613d"),
            (2, "01613D"),
            (3, "000000"),
            (11, "abcdef"),
            (4, "12345"),
        ] {
            s.paired_sensors.insert(z, u.into());
        }
        let fixed = s.normalize();
        assert_eq!(fixed.len(), 4, "{fixed:?}");
        assert_eq!(
            s.paired_sensors.into_iter().collect::<Vec<_>>(),
            vec![(1, "01613d".to_string())]
        );
    }

    #[test]
    fn round_trip() {
        let d = tmpdir("roundtrip");
        let p = d.join("state.json");
        let mut s = AppState {
            count_down_to_off: 30,
            climate_control_enabled: true,
            quiet_night_running: true,
            quiet_night_saved: Some(Saved {
                status: [1, 1, 3, 48, 2, 1, 0],
                zones: vec![(1, [1, 0xe4, 0, 48, 0, 0, 0])],
            }),
            ..Default::default()
        };
        s.names.system = Some("Home".into());
        s.names.zones.insert(2, "Bed 1".into());
        s.scenes.scenes.insert(
            "s10001".into(),
            serde_json::json!({"id":"s10001","name":"Morning","startTime":390,"activeDays":30}),
        );
        s.scenes.scenes_order.push("s10001".into());
        save(&p, &s).unwrap();
        let (back, warnings) = load(&p);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(back, s);
        assert!(!d.join("state.json.tmp").exists());
    }

    #[test]
    fn missing_file_is_defaults_without_warning() {
        let d = tmpdir("missing");
        let (s, w) = load(&d.join("nope.json"));
        assert_eq!(s, AppState::default());
        assert!(w.is_empty());
    }

    #[test]
    fn corrupt_file_is_defaults_with_warning() {
        let d = tmpdir("corrupt");
        let p = d.join("state.json");
        std::fs::write(&p, "{not json").unwrap();
        let (s, w) = load(&p);
        assert_eq!(s, AppState::default());
        assert!(w[0].contains("corrupt"), "{w:?}");
    }

    #[test]
    fn partial_and_out_of_range_files_are_repaired() {
        let (s, fixed) = AppState::from_json(
            r#"{"countDownToOn": 5000, "myAutoCoolTarget": 21, "myAutoHeatTarget": 20,
                "names": {"aircon": "\u0007  ", "zones": {"3": "Study", "11": "x"}},
                "quietNightRunning": true}"#,
        )
        .unwrap();
        assert_eq!(s.count_down_to_on, MAX_TIMER_MINUTES);
        assert_eq!((s.my_auto_cool_target, s.my_auto_heat_target), (24.0, 20.0));
        assert_eq!(s.names.aircon, None);
        assert_eq!(s.names.zones.get(&3).map(String::as_str), Some("Study"));
        assert!(!s.names.zones.contains_key(&11));
        assert!(!s.quiet_night_running);
        assert_eq!(fixed.len(), 5, "{fixed:?}");
    }

    #[test]
    fn invalid_quiet_night_payloads_are_discarded() {
        // Fan 255 / setpoint 127.5 °C must never reach the bus.
        let (s, fixed) = AppState::from_json(
            r#"{"quietNightRunning": true,
                "quietNightSaved": {"status": [1,1,255,255,0,1,0], "zones": []},
                "quietNightTransition": {"steps": [{"register": 3, "zone": 1,
                    "target": [1,228,0,200,0,0,0], "from": [1,228,0,48,0,0,0]}], "attempts": 0}}"#,
        )
        .unwrap();
        assert!(s.quiet_night_saved.is_none());
        assert!(s.quiet_night_transition.is_none());
        assert!(!s.quiet_night_running);
        assert_eq!(fixed.len(), 3, "{fixed:?}");
        // In range, but the step names zone 2 while the payloads are zone 1's.
        let (s, fixed) = AppState::from_json(
            r#"{"quietNightTransition": {"steps": [{"register": 3, "zone": 2,
                "target": [1,228,0,32,0,0,0], "from": [1,228,0,48,0,0,0]}], "attempts": 0}}"#,
        )
        .unwrap();
        assert!(s.quiet_night_transition.is_none(), "{fixed:?}");
        // A status step must use zone 0.
        let (s, _) = AppState::from_json(
            r#"{"quietNightTransition": {"steps": [{"register": 5, "zone": 1,
                "target": [1,3,3,32,0,1,0], "from": [1,1,3,48,0,1,0]}], "attempts": 0}}"#,
        )
        .unwrap();
        assert!(s.quiet_night_transition.is_none());
        // Valid ones are kept.
        let (s, fixed) = AppState::from_json(
            r#"{"quietNightRunning": true,
                "quietNightSaved": {"status": [1,1,3,48,0,1,0], "zones": [[2,[2,178,1,48,21,3,0]]]}}"#,
        )
        .unwrap();
        assert!(s.quiet_night_running && fixed.is_empty(), "{fixed:?}");
    }

    #[test]
    fn start_transition_without_running_state_is_discarded() {
        let (s, fixed) = AppState::from_json(
            r#"{"quietNightRunning": false,
                "quietNightTransition": {"steps": [{"register": 5, "zone": 0,
                    "target": [1,3,3,32,0,1,0], "from": [1,1,3,48,0,1,0]}], "attempts": 0}}"#,
        )
        .unwrap();
        assert!(s.quiet_night_transition.is_none(), "{fixed:?}");
        // A restore transition is kept without running state.
        let (s, _) = AppState::from_json(
            r#"{"quietNightTransition": {"steps": [{"register": 5, "zone": 0,
                "target": [1,1,3,48,0,1,0], "from": [1,3,3,32,0,1,0]}], "attempts": 0, "restore": true}}"#,
        )
        .unwrap();
        assert!(s.quiet_night_transition.is_some());
    }

    #[test]
    fn names_and_targets() {
        assert_eq!(
            sanitize_name("  Living\u{1b}[0m room ").unwrap(),
            "Living[0m room"
        );
        assert!(sanitize_name("\n\t").is_err());
        assert!(sanitize_name(&"x".repeat(33)).is_err());
        assert!(sanitize_name(&"é".repeat(32)).is_ok());
        assert!(targets_valid(24.0, 20.0));
        assert!(!targets_valid(23.0, 20.0)); // gap < 4
        assert!(!targets_valid(33.0, 20.0));
        assert!(!targets_valid(24.0, 15.0));
    }
}
