//! Tablet-side control features, as pure functions over the bus snapshot,
//! the tablet-side state and the time. Each returns a [`Plan`]: ordinary
//! register-05 / register-03 writes for the session queue, plus the new
//! tablet-side state. The daemon calls [`evaluate`] every 30 s and whenever
//! the state changes, and [`tick_timers`] once a minute.
//!
//! - On/off timers: count down once a minute; at zero turn the unit on/off.
//! - Climate control: keep MyZone on the open sensor zone furthest from its
//!   setpoint in the direction of the current mode.
//! - MyAuto: switch between cool and heat to keep sensor zones within the
//!   cool/heat targets; reported as mode "myauto".
//! - Quiet night (MySleep$aver): in its window (default 22:00–06:00), once
//!   cooling has brought the open sensor zones close to their setpoints,
//!   switch to fan only (or low-fan cooling), resume cooling if a zone gets
//!   too warm, and restore the previous settings when the window ends.
//!
//! Behaviour follows observed behaviour of the original tablet; items marked
//! "unverified" are logged when they act, to be confirmed on install day.

use std::time::Instant;

use crate::api::{view, write, View};
use crate::bridge::{BusState, Plan};
use crate::registers::{SystemStatus, ZoneState};
use crate::state::{
    targets_valid, AppState, NightMode, Saved, Step, Transition, DEFAULT_COOL_TARGET,
    DEFAULT_HEAT_TARGET,
};

const MODE_COOL: u8 = 1;
const MODE_HEAT: u8 = 2;
const MODE_VENT: u8 = 3;
/// 16 °C on the wire (°C × 2).
const QUIET_SET_TEMP: u8 = 32;
/// Default quiet night window, local time, minutes after midnight.
pub const QUIET_START: u16 = 22 * 60;
pub const QUIET_END: u16 = 6 * 60;
const FAN_LOW_SPEED: u8 = 1;
/// Evaluations (30 s apart) a quiet-night transition may take before it is
/// given up: about 10 minutes.
pub const TRANSITION_ATTEMPTS: u32 = 20;

fn wire(t: f32) -> u8 {
    (t * 2.0).round() as u8
}

/// Tablet-side features offered to apps (config `features`). A feature not
/// offered is hidden from `getSystemData`, refused in `setAircon` and never
/// run, whatever the state file says; its saved setting is kept, so offering
/// it again restores it. Some original tablets do not offer all four, and
/// Home Assistant only creates their controls when they are reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offered {
    pub climate_control: bool,
    pub my_auto: bool,
    pub quiet_night: bool,
    /// MyFan (fan "autoAA", ductbridge's room-sensor fan speed).
    pub my_fan: bool,
    /// Whether the unit's own automatic fan ("auto") may be used, e.g. by
    /// MyFan while it is switched off. Config `auto_fan`.
    pub auto_fan: AutoFan,
}

/// Config `auto_fan`. Boxes do not report whether their unit has an
/// automatic fan, so `Auto` goes by the unit type the box reports
/// ([`unit_has_auto_fan`]; a type not listed counts as having one); `On`
/// and `Off` override it. See [`BusState::auto_fan_ok`].
///
/// [`BusState::auto_fan_ok`]: crate::bridge::BusState::auto_fan_ok
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutoFan {
    #[default]
    Auto,
    On,
    Off,
}

impl Default for Offered {
    fn default() -> Self {
        Offered {
            climate_control: true,
            my_auto: true,
            quiet_night: true,
            my_fan: true,
            auto_fan: AutoFan::Auto,
        }
    }
}

/// Whether a unit type (register 02 byte 0; legacy
/// `zoneStationHasUnitControl`) is known to have its own automatic fan.
/// `None` for types nobody has reported on yet. Unit type names: aa_interop
/// `spec/06-enums.md` 6.10. Add a type only from an observed system.
pub fn unit_has_auto_fan(unit_type: u8) -> Option<bool> {
    match unit_type {
        // Samsung DVM: auto fan applied on a real system (legacy box).
        0x19 => Some(true),
        _ => None,
    }
}

impl Offered {
    /// Config names, in display order.
    pub const NAMES: [&'static str; 4] = ["climate_control", "myauto", "quiet_night", "my_fan"];

    /// Parse a comma-separated list of [`Offered::NAMES`]; empty offers none.
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut o = Offered {
            climate_control: false,
            my_auto: false,
            quiet_night: false,
            my_fan: false,
            auto_fan: AutoFan::Auto,
        };
        for name in s.split(',').map(str::trim).filter(|n| !n.is_empty()) {
            match name {
                "climate_control" => o.climate_control = true,
                "myauto" => o.my_auto = true,
                "quiet_night" => o.quiet_night = true,
                "my_fan" => o.my_fan = true,
                _ => {
                    return Err(format!(
                        "feature {name:?} (climate_control, myauto, quiet_night, my_fan)"
                    ))
                }
            }
        }
        Ok(o)
    }

    /// Names of the features not offered.
    pub fn hidden(self) -> Vec<&'static str> {
        let on = [
            self.climate_control,
            self.my_auto,
            self.quiet_night,
            self.my_fan,
        ];
        Self::NAMES
            .iter()
            .zip(on)
            .filter(|(_, on)| !on)
            .map(|(n, _)| *n)
            .collect()
    }

    /// The tablet-side state as the features see it: features not offered
    /// are off.
    pub fn effective(self, app: &AppState) -> AppState {
        let mut a = app.clone();
        if !self.climate_control {
            a.climate_control_enabled = false;
        }
        if !self.my_auto {
            a.my_auto_enabled = false;
            a.my_auto_selected = false;
        }
        if !self.quiet_night {
            a.quiet_night_enabled = false;
        }
        if !self.my_fan {
            a.my_fan_enabled = false;
            a.my_fan_selected = false;
        }
        a
    }

    /// Put back the saved settings [`Offered::effective`] switched off.
    fn restore_hidden(self, app: &mut AppState, saved: &AppState) {
        if !self.climate_control {
            app.climate_control_enabled = saved.climate_control_enabled;
        }
        if !self.my_auto {
            app.my_auto_enabled = saved.my_auto_enabled;
            app.my_auto_selected = saved.my_auto_selected;
        }
        if !self.quiet_night {
            app.quiet_night_enabled = saved.quiet_night_enabled;
        }
        if !self.my_fan {
            app.my_fan_enabled = saved.my_fan_enabled;
            // A MyFan that was running when it was hidden has been replaced
            // by a fixed speed (see `evaluate`); it does not come back.
            app.my_fan_selected = false;
        }
    }
}

/// Local wall-clock time (the Pi's clock and time zone), known only while
/// the clock is NTP-synchronised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Local {
    /// Minutes after midnight.
    pub minute: u16,
    /// 0 = Sunday … 6 = Saturday.
    pub weekday: u8,
    /// Days since 1970-01-01 in local time (tells one day from the next).
    pub day: u32,
    /// Seconds since the Unix epoch (UTC), for timestamps shown to apps.
    pub unix: u64,
}

/// Which features are currently in control.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Running {
    pub climate_control: bool,
    pub my_auto: bool,
    pub quiet_night: bool,
}

/// Is the unit on, per the desired (pending or confirmed) status?
fn desired_status(v: &View) -> Option<[u8; 7]> {
    v.desired(SystemStatus::REG, 0).map(|r| r.payload)
}

pub fn running(st: &BusState, now: Instant) -> Running {
    let Ok(v) = view(st, now) else {
        return Running {
            quiet_night: st.app.quiet_night_running,
            ..Running::default()
        };
    };
    running_in(&v, &st.offered.effective(&st.app))
}

fn running_in(v: &View, app: &AppState) -> Running {
    let p = desired_status(v).unwrap_or_default();
    let on = p[0] == 1;
    let quiet = app.quiet_night_running;
    let my_auto = app.my_auto_enabled && app.my_auto_selected && on && !quiet;
    let climate = app.climate_control_enabled
        && on
        && matches!(p[1], MODE_COOL | MODE_HEAT)
        && !quiet
        && !my_auto;
    Running {
        climate_control: climate,
        my_auto,
        quiet_night: quiet,
    }
}

/// A zone as the features see it.
#[derive(Debug, Clone, Copy)]
struct Zone {
    n: u8,
    /// Desired payload (pending write or confirmed report).
    p: [u8; 7],
    has_sensor: bool,
    measured: Option<f32>,
}

impl Zone {
    fn open(&self) -> bool {
        self.p[1] & 0x80 != 0
    }
    fn set_temp(&self) -> f32 {
        self.p[3] as f32 / 2.0
    }
}

fn zones(v: &View) -> Vec<Zone> {
    (1..=v.zone_count())
        .filter_map(|n| {
            // Sensor and measurement come from the box's report; open,
            // damper and setpoint from the desired value.
            let (z, _) = v.zone(n)?;
            let p = v.desired(ZoneState::REG, n)?.payload;
            Some(Zone {
                n,
                p,
                has_sensor: z.sensor_type > 0,
                measured: z.measured_temp,
            })
        })
        .collect()
}

fn zone_write(v: &View, n: u8, open: bool, percent: u8, set: u8) -> crate::record::Record {
    write(
        v.unit,
        ZoneState::REG,
        [n, u8::from(open) << 7 | (percent & 0x7f), 0, set, 0, 0, 0],
    )
}

/// Periodic evaluation of quiet night, MyAuto and climate control.
/// `local` is local time, or `None` when the clock is not known to be
/// right (not synchronised by NTP): quiet night then does not start, and a
/// running one waits for the clock (or for being disabled) before ending.
pub fn evaluate(st: &BusState, now: Instant, local: Option<Local>) -> Plan {
    let Ok(v) = view(st, now) else {
        return Plan::default();
    };
    let minute = local.map(|l| l.minute);
    // Features not offered count as disabled: a running quiet night ends
    // and restores, as if it had been switched off.
    let mut app = st.offered.effective(&st.app);
    let mut plan = Plan::default();
    advance_transition(&v, &mut app, &mut plan);
    // Stopping (disabled, or the window ended) supersedes an unfinished
    // start: drop its outstanding writes and restore instead.
    let stop = app.quiet_night_running
        && (!app.quiet_night_enabled
            || minute.map(|m| app.sleep_saver.in_window(m)) == Some(false));
    let mut force = Vec::new();
    if stop
        && app
            .quiet_night_transition
            .as_ref()
            .is_some_and(|t| !t.restore)
    {
        // Its writes may still be queued or in flight: restore every key it
        // touched, even where the mirror already shows the saved value, so
        // the restore is ordered after them on the bus.
        let t = app.quiet_night_transition.take().expect("checked");
        force = t.steps.iter().map(|s| (s.register, s.zone)).collect();
        plan.writes.clear();
        plan.log
            .push("quiet night: stopping before its start completed".into());
    }
    if app.quiet_night_transition.is_none() {
        quiet_night(&v, &mut app, local, &force, &mut plan);
    }
    // While quiet night is starting or ending, the other features wait:
    // they would build on the values being replaced.
    if app.quiet_night_transition.is_none() && plan.writes.is_empty() {
        let r = running_in(&v, &app);
        if r.my_auto {
            my_auto(&v, &mut app, &mut plan);
        } else if r.climate_control {
            climate_control(&v, &mut plan);
        }
    }
    // MyFan follows whatever the other features decided (same status write).
    if app.quiet_night_transition.is_none() {
        my_fan(&v, &app, st.auto_fan_ok(), &mut plan);
        fan_fallback(&v, st, &app, &mut plan);
    }
    st.offered.restore_hidden(&mut app, &st.app);
    if app != st.app {
        plan.app = Some(app);
    }
    plan
}

/// Does `read` show `target` for the bytes a write sets?
fn shows(register: u8, read: &[u8; 7], target: &[u8; 7]) -> bool {
    if register == SystemStatus::REG {
        read[1..6] == target[1..6]
    } else {
        read[1] == target[1] && read[3] == target[3]
    }
}

/// The write for a step, built on the current desired value (status keeps
/// its on/off and RF id; zones use the write format).
fn step_write(v: &View, step: &Step) -> crate::record::Record {
    if step.register == SystemStatus::REG {
        let mut s = desired_status(v).unwrap_or(step.target);
        s[1..6].copy_from_slice(&step.target[1..6]);
        write(v.unit, SystemStatus::REG, s)
    } else {
        let t = step.target;
        zone_write(v, step.zone, t[1] & 0x80 != 0, t[1], t[3])
    }
}

/// Follow a quiet-night start/end until the box reflects every write. A
/// dropped write (no longer pending, register unchanged) is reissued; a
/// register the user has changed since is left alone.
fn advance_transition(v: &View, app: &mut AppState, plan: &mut Plan) {
    let Some(mut t) = app.quiet_night_transition.take() else {
        return;
    };
    t.attempts += 1;
    let mut left = Vec::new();
    for step in t.steps {
        let key = (v.unit.0, v.unit.1, step.register, step.zone);
        let Some(read) = v.st.registers.get(&key).map(|r| r.payload) else {
            continue;
        };
        // A fresh pending write means the mirror may not show it yet, even
        // where it already matches (e.g. a restore to unchanged values).
        let pending = v.st.pending.get(&key).is_some_and(|p| {
            v.now.saturating_duration_since(p.accepted) < crate::bridge::PENDING_TTL
        });
        if pending {
            left.push(step); // still on its way
        } else if shows(step.register, &read, &step.target) {
            // done
        } else if shows(step.register, &read, &step.from) {
            plan.writes.push(step_write(v, &step)); // dropped: reissue
            left.push(step);
        }
        // else: changed by someone else since; leave it.
    }
    if left.is_empty() {
        return;
    }
    if t.attempts > TRANSITION_ATTEMPTS {
        plan.log.push(format!(
            "quiet night: {} change(s) never reflected by the control box; giving up",
            left.len()
        ));
        plan.writes.clear();
        return;
    }
    if !plan.writes.is_empty() {
        plan.log
            .push("quiet night: reissuing writes the control box dropped".into());
    }
    app.quiet_night_transition = Some(Transition {
        steps: left,
        attempts: t.attempts,
        restore: t.restore,
    });
}

/// Queue a write and record it as a step of the current transition.
fn transition_write(v: &View, steps: &mut Vec<Step>, plan: &mut Plan, step: Step) {
    plan.writes.push(step_write(v, &step));
    steps.push(step);
}

/// Local time as one number of minutes, to measure time between switches.
fn stamp(l: Local) -> u32 {
    l.day * 24 * 60 + u32::from(l.minute)
}

/// Has `min_switch_minutes` passed since quiet night last switched? A
/// switch stamped in the future (the clock went back) counts as long ago.
fn switch_allowed(app: &AppState, now: Option<u32>) -> bool {
    match (app.quiet_night_switched, now) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(then), Some(now)) => {
            now < then || now - then >= u32::from(app.sleep_saver.min_switch_minutes)
        }
    }
}

/// The open sensor zones counted at night that are `margin(zone)` °C or
/// more above `set` (open and setpoint on the wire for each zone), as
/// "zN m/set" for the log.
fn warm_zones(
    zs: &[Zone],
    cfg: &crate::state::SleepSaverSettings,
    set: impl Fn(&Zone) -> Option<(bool, u8)>,
    margin: impl Fn(u8) -> f32,
) -> Vec<String> {
    zs.iter()
        .filter(|z| z.has_sensor && cfg.counts(z.n))
        .filter_map(|z| {
            let (open, s) = set(z)?;
            let m = z.measured?;
            let s = s as f32 / 2.0;
            (open && m >= s + margin(z.n)).then(|| format!("z{} {m:.1}/{s:.1} °C", z.n))
        })
        .collect()
}

/// Restore what quiet night replaced; on/off stays as it is now (whether
/// the original also turns the unit off is unverified).
fn quiet_night_restore(
    v: &View,
    app: &mut AppState,
    p: [u8; 7],
    force: &[(u8, u8)],
    steps: &mut Vec<Step>,
    plan: &mut Plan,
) {
    if let Some(saved) = app.quiet_night_saved.take() {
        let mut s = p;
        s[1..6].copy_from_slice(&saved.status[1..6]);
        if s != p || force.contains(&(SystemStatus::REG, 0)) {
            let step = Step {
                register: SystemStatus::REG,
                zone: 0,
                target: s,
                from: p,
            };
            transition_write(v, steps, plan, step);
        }
        for z in zones(v) {
            if let Some((_, sp)) = saved.zones.iter().find(|(n, _)| *n == z.n) {
                if sp[1] != z.p[1] || sp[3] != z.p[3] || force.contains(&(ZoneState::REG, z.n)) {
                    let target = [z.n, sp[1], 0, sp[3], 0, 0, 0];
                    let step = Step {
                        register: ZoneState::REG,
                        zone: z.n,
                        target,
                        from: z.p,
                    };
                    transition_write(v, steps, plan, step);
                }
            }
        }
    }
    app.quiet_night_running = false;
}

/// Quiet night (MySleep$aver). In the window, while on and cooling, it
/// switches to the night mode once every open sensor zone is within
/// `cool_enough` of its setpoint; while it runs, an open sensor zone
/// `too_warm` above its pre-night setpoint resumes cooling (the previous
/// settings are restored, and the night mode comes back once cool enough
/// again), at most once per `min_switch_minutes`. The window's end, or
/// disabling it, restores the previous settings.
///
/// `force`: registers (register, zone) to restore even if they already show
/// the saved value (outstanding writes of a superseded start).
fn quiet_night(
    v: &View,
    app: &mut AppState,
    local: Option<Local>,
    force: &[(u8, u8)],
    plan: &mut Plan,
) {
    let Some(p) = desired_status(v) else { return };
    let cfg = app.sleep_saver.clone();
    // Unknown time: neither in nor out of the window.
    let in_window = local.map(|l| cfg.in_window(l.minute));
    let now = local.map(stamp);
    if !app.quiet_night_running && (!app.quiet_night_enabled || in_window == Some(false)) {
        app.quiet_night_switched = None; // night over (e.g. ended while cooling resumed)
    }
    let mut steps = Vec::new();
    if app.quiet_night_running && (!app.quiet_night_enabled || in_window == Some(false)) {
        quiet_night_restore(v, app, p, force, &mut steps, plan);
        app.quiet_night_switched = None;
        plan.log.push(
            "quiet night: ended, previous settings restored (unit left on/off as is; unverified)"
                .into(),
        );
    } else if app.quiet_night_running && p[0] == 1 && switch_allowed(app, now) {
        let zs = zones(v);
        let saved = app.quiet_night_saved.as_ref().map(|s| s.zones.clone());
        let saved = saved.unwrap_or_default();
        let warm = warm_zones(
            &zs,
            &cfg,
            |z| {
                let (_, sp) = saved.iter().find(|(n, _)| *n == z.n)?;
                Some((sp[1] & 0x80 != 0, sp[3]))
            },
            |n| cfg.too_warm_for(n),
        );
        if !warm.is_empty() {
            quiet_night_restore(v, app, p, &[], &mut steps, plan);
            app.quiet_night_switched = now;
            plan.log.push(format!(
                "quiet night: too warm ({}), cooling resumed",
                warm.join(", ")
            ));
        }
    } else if !app.quiet_night_running
        && app.quiet_night_enabled
        && in_window == Some(true)
        && p[0] == 1
        && p[1] == MODE_COOL
        && switch_allowed(app, now)
    {
        // Start while in the window and cooling (cool, or MyAuto cooling,
        // which is "cool" on the bus). Exact trigger unverified.
        let zs = zones(v);
        // Temperatures come in tenths: "within 0.5" means warm from 0.6 up.
        let warm = warm_zones(
            &zs,
            &cfg,
            |z| Some((z.open(), z.p[3])),
            |n| cfg.cool_enough_for(n) + 0.05,
        );
        if !warm.is_empty() {
            return; // keep cooling until the zones are close enough
        }
        app.quiet_night_saved = Some(Saved {
            status: p,
            zones: zs.iter().map(|z| (z.n, z.p)).collect(),
        });
        app.quiet_night_running = true;
        app.quiet_night_switched = now;
        let mut s = p;
        match cfg.night_mode {
            NightMode::Vent => {
                s[1] = MODE_VENT;
                if s[4] == 0 {
                    s[3] = QUIET_SET_TEMP;
                }
            }
            NightMode::LowFan => s[2] = FAN_LOW_SPEED,
        }
        if s != p {
            let step = Step {
                register: SystemStatus::REG,
                zone: 0,
                target: s,
                from: p,
            };
            transition_write(v, &mut steps, plan, step);
        }
        for z in zs.into_iter().filter(|_| cfg.night_mode == NightMode::Vent) {
            let target = if z.has_sensor && z.p[3] != QUIET_SET_TEMP {
                [z.n, z.p[1], 0, QUIET_SET_TEMP, 0, 0, 0]
            } else if !z.has_sensor && z.open() && z.p[1] & 0x7f != 100 {
                [z.n, 0x80 | 100, 0, z.p[3], 0, 0, 0]
            } else {
                continue;
            };
            let step = Step {
                register: ZoneState::REG,
                zone: z.n,
                target,
                from: z.p,
            };
            transition_write(v, &mut steps, plan, step);
        }
        let what = match cfg.night_mode {
            NightMode::Vent => "fan only",
            NightMode::LowFan => "cooling on low fan",
        };
        plan.log.push(format!(
            "quiet night: started, {what} until {} (trigger unverified)",
            crate::state::format_hhmm(cfg.end)
        ));
    }
    if !steps.is_empty() {
        app.quiet_night_transition = Some(Transition {
            steps,
            attempts: 0,
            restore: !app.quiet_night_running,
        });
    }
}

fn climate_control(v: &View, plan: &mut Plan) {
    let Some(p) = desired_status(v) else { return };
    let heating = p[1] == MODE_HEAT;
    let best = zones(v)
        .into_iter()
        .filter(|z| z.has_sensor && z.open())
        .filter_map(|z| {
            let m = z.measured?;
            let err = if heating {
                z.set_temp() - m
            } else {
                m - z.set_temp()
            };
            (err > 0.0).then_some((z.n, err))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((n, err)) = best {
        if p[4] != n {
            let mut s = p;
            s[4] = n;
            plan.writes.push(write(v.unit, SystemStatus::REG, s));
            plan.log.push(format!(
                "climate control: MyZone {} -> {n} ({err:.1} °C from setpoint)",
                p[4]
            ));
        }
    }
}

fn my_auto(v: &View, app: &mut AppState, plan: &mut Plan) {
    let Some(p) = desired_status(v) else { return };
    if !targets_valid(app.my_auto_cool_target, app.my_auto_heat_target) {
        app.my_auto_cool_target = DEFAULT_COOL_TARGET;
        app.my_auto_heat_target = DEFAULT_HEAT_TARGET;
        plan.log
            .push("MyAuto: invalid targets reset to cool 24 / heat 20".into());
    }
    let (cool_t, heat_t) = (app.my_auto_cool_target, app.my_auto_heat_target);
    let sensed: Vec<(Zone, f32)> = zones(v)
        .into_iter()
        .filter(|z| z.has_sensor && z.open())
        .filter_map(|z| Some((z, z.measured?)))
        .collect();
    let hottest = sensed
        .iter()
        .filter(|(_, m)| *m >= cool_t + 0.5)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(z, _)| z.n);
    let coldest = sensed
        .iter()
        .filter(|(_, m)| *m < heat_t)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(z, _)| z.n);
    let choice = match (hottest, coldest) {
        (Some(h), Some(c)) => {
            plan.log.push(
                "MyAuto: zones both too hot and too cold; staying in the current mode (unverified)"
                    .into(),
            );
            Some(if app.my_auto_cooling {
                (true, h)
            } else {
                (false, c)
            })
        }
        (Some(h), None) => Some((true, h)),
        (None, Some(c)) => Some((false, c)),
        (None, None) => None,
    };
    if let Some((cooling, _)) = choice {
        if cooling != app.my_auto_cooling {
            plan.log.push(format!(
                "MyAuto: switching to {}",
                if cooling { "cool" } else { "heat" }
            ));
        }
        app.my_auto_cooling = cooling;
    }
    let target = wire(if app.my_auto_cooling { cool_t } else { heat_t });
    let mut s = p;
    s[1] = if app.my_auto_cooling {
        MODE_COOL
    } else {
        MODE_HEAT
    };
    s[3] = target;
    // No sensor zones: leave MyZone alone.
    if let Some((_, zone)) = choice {
        s[4] = zone;
    }
    if s != p {
        plan.writes.push(write(v.unit, SystemStatus::REG, s));
    }
    // Every sensor zone's setpoint follows the active target.
    for z in zones(v).into_iter().filter(|z| z.has_sensor) {
        if z.p[3] != target {
            plan.writes
                .push(zone_write(v, z.n, z.open(), z.p[1], target));
        }
    }
}

/// Which timers have had a full minute since they were set or last counted:
/// the generation each was due for (see [`AppState::count_down_to_on_gen`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Due {
    pub on: Option<u32>,
    pub off: Option<u32>,
}

impl Due {
    pub fn any(self) -> bool {
        self.on.is_some() || self.off.is_some()
    }
}

/// Measures each timer's minutes from when it was set, not from daemon
/// start, so a 1-minute timer always runs a full minute. Every client
/// assignment (even to the same value) bumps the timer's generation, which
/// restarts its minute here.
#[derive(Debug, Clone, Default)]
pub struct TimerClock {
    elapsed: [u32; 2],
    gen: [Option<u32>; 2],
}

impl TimerClock {
    /// Advance by `secs` of wall time and report which timers are due.
    pub fn advance(&mut self, app: &AppState, secs: u32) -> Due {
        let timers = [
            (app.count_down_to_on, app.count_down_to_on_gen),
            (app.count_down_to_off, app.count_down_to_off_gen),
        ];
        let mut due = [None; 2];
        for (i, &(value, gen)) in timers.iter().enumerate() {
            if value == 0 {
                self.elapsed[i] = 0;
                self.gen[i] = None;
                continue;
            }
            if self.gen[i] != Some(gen) {
                // Newly (re-)armed during this interval: count from now, so
                // time before the assignment never counts.
                self.gen[i] = Some(gen);
                self.elapsed[i] = 0;
                continue;
            }
            // Capped: a minute that ends while the bus is not ready counts
            // once, as soon as it is ready again.
            self.elapsed[i] = (self.elapsed[i] + secs).min(60);
            if self.elapsed[i] >= 60 {
                due[i] = Some(gen);
            }
        }
        Due {
            on: due[0],
            off: due[1],
        }
    }

    /// Call after `tick_timers` for `due` was applied (or did nothing
    /// because the bus was not ready): restart those timers' minutes, unless
    /// a client re-armed them meanwhile (then `advance` restarts them).
    pub fn ticked(&mut self, due: Due) {
        for (i, d) in [due.on, due.off].into_iter().enumerate() {
            if d.is_some() && self.gen[i] == d {
                self.elapsed[i] = 0;
            }
        }
    }
}

/// Count down the timers that are `due` by one minute and fire them at
/// zero. Timers pause (no countdown) while the bus is not ready.
pub fn tick_timers(st: &BusState, now: Instant, due: Due) -> Plan {
    let app0 = &st.app;
    if !due.any() {
        return Plan::default();
    }
    let Ok(v) = view(st, now) else {
        return Plan::default();
    };
    let Some(p) = desired_status(&v) else {
        return Plan::default();
    };
    let mut app = app0.clone();
    let mut plan = Plan::default();
    let mut s = p;
    // Checked under the submission lock: a timer re-armed since `due` was
    // computed (different generation) is not counted down now.
    if due.on == Some(app.count_down_to_on_gen) && app.count_down_to_on > 0 {
        app.count_down_to_on -= 1;
        if app.count_down_to_on == 0 {
            s[0] = 1;
            plan.log
                .push("timer: countDownToOn reached 0, turning on".into());
        }
    }
    if due.off == Some(app.count_down_to_off_gen) && app.count_down_to_off > 0 {
        app.count_down_to_off -= 1;
        if app.count_down_to_off == 0 {
            s[0] = 0;
            plan.log
                .push("timer: countDownToOff reached 0, turning off".into());
        }
    }
    if s != p {
        plan.writes.push(write(v.unit, SystemStatus::REG, s));
    }
    if app != *app0 {
        plan.app = Some(app);
    }
    plan
}

// ------------------------------------------------------------------ MyFan

const FAN_LOW: u8 = 1;
const FAN_MEDIUM: u8 = 2;
const FAN_HIGH: u8 = 3;
const FAN_AUTO: u8 = 4;
const MODE_AUTO: u8 = 4;
const MODE_DRY: u8 = 5;

/// MyFan (`fan: "autoAA"`) is run by ductbridge, as the original tablet ran
/// it: the box only ever gets low, medium, high or auto, never fan 5.
///
/// Each zone's air demand (0–100): closed 0; open without a sensor, its
/// damper %; with a sensor, in vent mode 100, MyZone 100, else by its error
/// (cool: measured − set, heat: set − measured, auto: either way): at or
/// past the setpoint 0, beyond `band` 100, in between from `min_open` up to
/// 100. The average over all zones picks low (≤ `low_max`), medium (≤
/// `medium_max`) or high, with `hysteresis` around each limit; and the worst
/// open sensor zone sets a floor: ≥ `worst_high` °C off → high, ≥
/// `worst_medium` → medium. Dry mode → low; quiet night running → low.
/// Switched off (`aaAutoFanModeEnabled` false) → the unit's auto fan, or
/// low where the unit has none (config `auto_fan`).
/// `p` is the status payload the speed is for (it may carry a mode another
/// feature is just switching to).
pub(crate) fn my_fan_speed(
    v: &View,
    app: &AppState,
    auto_fan_ok: bool,
    p: [u8; 7],
) -> (u8, String) {
    if !app.my_fan_enabled {
        return if auto_fan_ok {
            (FAN_AUTO, "MyFan switched off: auto".into())
        } else {
            (FAN_LOW, "MyFan switched off, no auto fan: low".into())
        };
    }
    if app.quiet_night_running {
        return (FAN_LOW, "quiet night: low".into());
    }
    let mode = p[1];
    if mode == MODE_DRY {
        return (FAN_LOW, "dry mode: low".into());
    }
    let cfg = &app.my_fan;
    let my_zone = p[4];
    let current = p[2];
    let mut total = 0.0;
    let mut worst: f32 = 0.0;
    let mut parts = Vec::new();
    let mut weight = 0.0;
    let count = v.zone_count().max(1) as f32;
    for z in &zones(v) {
        if z.open() {
            let share = if cfg.weight_by_damper && !z.has_sensor {
                (z.p[1] & 0x7F).min(100) as f32 / 100.0
            } else {
                1.0
            };
            weight += cfg.weight(z.n) * share;
        }
        let demand = if !z.open() {
            0.0
        } else if !z.has_sensor {
            (z.p[1] & 0x7F) as f32
        } else if mode == MODE_VENT || z.n == my_zone {
            100.0
        } else {
            match z.measured {
                None => 0.0,
                Some(m) => {
                    let error = match mode {
                        MODE_HEAT => z.set_temp() - m,
                        MODE_AUTO => (m - z.set_temp()).abs(),
                        _ => m - z.set_temp(),
                    };
                    worst = worst.max(error);
                    if error <= 0.0 {
                        0.0
                    } else if error >= cfg.band {
                        100.0
                    } else {
                        cfg.min_open + (100.0 - cfg.min_open) * error / cfg.band
                    }
                }
            }
        };
        total += demand;
        parts.push(format!("z{}={demand:.0}", z.n));
    }
    let avg = total / count;
    // Hysteresis: a limit moves up by `hysteresis` while below it, down
    // while above it, so demand sitting on a limit does not flip the fan.
    let past = |limit: f32, level: u8| {
        let h = if current >= level {
            -cfg.hysteresis
        } else {
            cfg.hysteresis
        };
        avg > limit + h
    };
    let mut speed = if past(cfg.medium_max, FAN_HIGH) {
        FAN_HIGH
    } else if past(cfg.low_max, FAN_MEDIUM) {
        FAN_MEDIUM
    } else {
        FAN_LOW
    };
    // Worst open sensor zone: a floor, so one room far off gets enough air
    // (0.2 °C of hysteresis once at that level).
    let floor_past = |limit: f32, level: u8| {
        let h = if current >= level { 0.2 } else { 0.0 };
        worst >= limit - h
    };
    if mode != MODE_VENT {
        if floor_past(cfg.worst_high, FAN_HIGH) {
            speed = speed.max(FAN_HIGH);
        } else if floor_past(cfg.worst_medium, FAN_MEDIUM) {
            speed = speed.max(FAN_MEDIUM);
        }
    }
    // Room weights: the open rooms' total caps the speed, last, so a small
    // room alone stays quiet however far off it is.
    let cap = if weight <= cfg.weight_low_max {
        FAN_LOW
    } else if weight <= cfg.weight_medium_max {
        FAN_MEDIUM
    } else {
        FAN_HIGH
    };
    let capped = speed > cap;
    speed = speed.min(cap);
    let name = ["", "low", "medium", "high"][speed as usize];
    (
        speed,
        format!(
            "MyFan: {name} (average {avg:.0}, worst zone {worst:.1} °C off, \
             open weight {weight:.0}{}; {})",
            if capped { ", capped" } else { "" },
            parts.join(" ")
        ),
    )
}

/// Replace a fan setting that is no longer available: a MyFan that was
/// running when `my_fan` was taken out of `features` becomes the unit's
/// auto fan (or low), and the unit's auto fan becomes low when the unit has
/// none (config `auto_fan`). `app` is the effective state (MyFan off when
/// hidden).
fn fan_fallback(v: &View, st: &BusState, app: &AppState, plan: &mut Plan) {
    if app.my_fan_selected {
        return;
    }
    let auto_ok = st.auto_fan_ok();
    let existing = plan
        .writes
        .iter()
        .position(|r| r.register == SystemStatus::REG);
    let Some(p) = existing
        .map(|i| plan.writes[i].payload)
        .or_else(|| desired_status(v))
    else {
        return;
    };
    let (speed, why) = if st.app.my_fan_selected && !st.offered.my_fan {
        if auto_ok {
            (FAN_AUTO, "MyFan is not offered (config features): auto fan")
        } else {
            (
                FAN_LOW,
                "MyFan is not offered (config features), no auto fan: low",
            )
        }
    } else if p[2] == FAN_AUTO && !auto_ok {
        (FAN_LOW, "the unit has no auto fan (config auto_fan): low")
    } else {
        return;
    };
    if p[2] == speed {
        return;
    }
    let mut s = p;
    s[2] = speed;
    match existing {
        Some(i) => plan.writes[i].payload = s,
        None => plan.writes.push(write(v.unit, SystemStatus::REG, s)),
    }
    plan.log.push(why.into());
}

/// While MyFan is selected and the unit is on, keep the fan at the speed
/// MyFan picks, merged into any status write the plan already has.
fn my_fan(v: &View, app: &AppState, auto_fan_ok: bool, plan: &mut Plan) {
    if !app.my_fan_selected {
        return;
    }
    let existing = plan
        .writes
        .iter()
        .position(|r| r.register == SystemStatus::REG);
    let p = match existing {
        Some(i) => plan.writes[i].payload,
        None => match desired_status(v) {
            Some(p) => p,
            None => return,
        },
    };
    if p[0] != 1 {
        return;
    }
    let (speed, why) = my_fan_speed(v, app, auto_fan_ok, p);
    crate::log_debug!("{why}");
    if p[2] == speed {
        return;
    }
    let mut s = p;
    s[2] = speed;
    match existing {
        Some(i) => plan.writes[i].payload = s,
        None => plan.writes.push(write(v.unit, SystemStatus::REG, s)),
    }
    plan.log.push(why);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{Bridge, TxMode};
    use crate::frame::encode;
    use crate::record::Record;

    /// Zone payload: number, open, damper %, sensor, setpoint °C, measured °C.
    fn z(n: u8, open: bool, pct: u8, sensor: bool, set: f32, measured: Option<f32>) -> String {
        let (mi, md) = measured.map_or((0, 0), |m| (m as u8, ((m * 10.0).round() as u8) % 10));
        format!(
            "0703abcde03{n:02x}{:02x}{:02x}{:02x}{mi:02x}{md:02x}00",
            u8::from(open) << 7 | pct,
            u8::from(sensor),
            wire(set)
        )
    }

    /// Status payload: on, mode, setpoint °C, MyZone.
    fn s(on: bool, mode: u8, set: f32, my_zone: u8) -> String {
        format!(
            "0703abcde05{:02x}{mode:02x}03{:02x}{my_zone:02x}0100",
            u8::from(on),
            wire(set)
        )
    }

    /// A ready bus state with the given status and zones.
    /// Local time `minute` on day 0.
    fn at(minute: u16) -> Option<Local> {
        Some(Local {
            minute,
            weekday: 0,
            day: 0,
            unix: minute as u64 * 60,
        })
    }

    fn bus(status: &str, zones: &[String], app: AppState) -> BusState {
        let t = Instant::now();
        let (mut b, h) = Bridge::new(TxMode::ListenOnly, t);
        let mut recs = vec![
            format!("0703abcde0120{:02x}0000000000", zones.len()),
            status.to_string(),
        ];
        for (i, zr) in zones.iter().enumerate() {
            recs.push(zr.clone());
            recs.push(format!("0703abcde04{:02x}006400000000", i + 1));
        }
        b.on_bytes(&encode(&format!("getCAN 1 {}", recs.join(" "))), t);
        let mut st = h.snapshot();
        st.app = app;
        st
    }

    fn status_write(p: &Plan) -> Option<[u8; 7]> {
        p.writes
            .iter()
            .find(|r| r.register == SystemStatus::REG)
            .map(|r| r.payload)
    }

    fn zone_writes(p: &Plan) -> Vec<&Record> {
        p.writes
            .iter()
            .filter(|r| r.register == ZoneState::REG)
            .collect()
    }

    const NOON: u16 = 12 * 60;
    const BOTH: Due = Due {
        on: Some(0),
        off: Some(0),
    };

    /// A client assignment of the off timer (bumps its generation).
    fn set_off(app: &mut AppState, minutes: u32) {
        app.count_down_to_off = minutes;
        app.count_down_to_off_gen = app.count_down_to_off_gen.wrapping_add(1);
    }

    #[test]
    fn a_timer_set_late_in_a_minute_still_runs_a_full_minute() {
        let mut clock = TimerClock::default();
        let mut app = AppState::default();
        // 59 s pass with no timer; then a 1-minute timer is set.
        assert_eq!(clock.advance(&app, 59), Due::default());
        set_off(&mut app, 1);
        // The interval in which it was set does not count (it may have been
        // set at any point in it).
        assert_eq!(clock.advance(&app, 1).off, None, "seen being set");
        assert_eq!(clock.advance(&app, 59).off, None, "59 s counted");
        let due = clock.advance(&app, 1);
        assert_eq!(due.off, Some(1), "60 s counted: due");
        // After the tick (value now 0) nothing is due.
        app.count_down_to_off = 0;
        clock.ticked(due);
        assert_eq!(clock.advance(&app, 60), Due::default());
    }

    #[test]
    fn re_arming_to_the_same_value_restarts_the_minute() {
        let mut clock = TimerClock::default();
        let mut app = AppState::default();
        set_off(&mut app, 1);
        clock.advance(&app, 0);
        assert!(!clock.advance(&app, 50).any());
        // Set to 1 again after 50 s: the value is unchanged, the minute is not.
        set_off(&mut app, 1);
        clock.advance(&app, 0);
        assert!(
            !clock.advance(&app, 10).any(),
            "would fire 10 s after re-arming"
        );
        assert_eq!(clock.advance(&app, 50).off, Some(2));
    }

    #[test]
    fn timer_clock_counts_each_minute_and_long_gaps_once() {
        let mut clock = TimerClock::default();
        let mut app = AppState {
            count_down_to_on: 3,
            count_down_to_off: 2,
            ..AppState::default()
        };
        clock.advance(&app, 0);
        assert_eq!(clock.advance(&app, 60), BOTH);
        app.count_down_to_on = 2; // as tick_timers would (same generation)
        app.count_down_to_off = 1;
        clock.ticked(BOTH);
        assert!(!clock.advance(&app, 30).any());
        // A long gap (bus not ready): each timer is due once, not ten times.
        assert_eq!(clock.advance(&app, 600), BOTH);
        clock.ticked(BOTH);
        assert_eq!(clock.advance(&app, 59), Due::default());
    }

    #[test]
    fn a_timer_re_armed_after_due_was_computed_is_not_counted_down() {
        let zones = [z(1, true, 100, false, 24.0, None)];
        let mut clock = TimerClock::default();
        let mut app = AppState::default();
        set_off(&mut app, 2);
        clock.advance(&app, 0);
        let due = clock.advance(&app, 60);
        assert_eq!(due.off, Some(1));
        // Before the tick takes the lock, a client sets it to 1 (new gen).
        set_off(&mut app, 1);
        let st = bus(&s(true, MODE_COOL, 24.0, 0), &zones, app.clone());
        let p = tick_timers(&st, Instant::now(), due);
        assert!(p.writes.is_empty() && p.app.is_none(), "not fired early");
        clock.ticked(due);
        // The re-armed timer runs its own full minute.
        clock.advance(&app, 0);
        assert!(!clock.advance(&app, 59).any());
        assert_eq!(clock.advance(&app, 1).off, Some(2));
    }

    #[test]
    fn timers_count_down_and_fire() {
        let zones = [z(1, true, 100, false, 24.0, None)];
        let app = AppState {
            count_down_to_off: 2,
            count_down_to_on: 0,
            ..AppState::default()
        };
        let st = bus(&s(true, MODE_COOL, 24.0, 0), &zones, app);
        let p = tick_timers(&st, Instant::now(), BOTH);
        assert!(p.writes.is_empty());
        let st = BusState {
            app: p.app.unwrap(),
            ..st
        };
        assert_eq!(st.app.count_down_to_off, 1);
        let p = tick_timers(&st, Instant::now(), BOTH);
        assert_eq!(status_write(&p).unwrap()[0], 0, "turned off");
        assert_eq!(p.app.as_ref().unwrap().count_down_to_off, 0);
        assert!(p.log[0].contains("countDownToOff"));

        let app = AppState {
            count_down_to_on: 1,
            ..AppState::default()
        };
        let st = bus(&s(false, MODE_COOL, 24.0, 0), &zones, app);
        let p = tick_timers(&st, Instant::now(), BOTH);
        assert_eq!(status_write(&p).unwrap()[0], 1, "turned on");

        // Nothing set: nothing happens.
        let st = bus(&s(false, MODE_COOL, 24.0, 0), &zones, AppState::default());
        assert_eq!(tick_timers(&st, Instant::now(), BOTH), Plan::default());
    }

    #[test]
    fn timers_pause_while_the_bus_is_not_ready() {
        let (_b, h) = Bridge::new(TxMode::ListenOnly, Instant::now());
        let mut st = h.snapshot();
        st.app.count_down_to_off = 3;
        assert_eq!(tick_timers(&st, Instant::now(), BOTH), Plan::default());
    }

    fn cc() -> AppState {
        AppState {
            climate_control_enabled: true,
            ..AppState::default()
        }
    }

    #[test]
    fn climate_control_picks_the_zone_furthest_from_setpoint() {
        let zones = [
            z(1, true, 100, true, 22.0, Some(25.0)), // 3 °C too warm
            z(2, true, 100, true, 22.0, Some(23.0)), // 1 °C
            z(3, false, 0, true, 22.0, Some(30.0)),  // closed: ignored
            z(4, true, 100, false, 22.0, None),      // no sensor
        ];
        let st = bus(&s(true, MODE_COOL, 22.0, 2), &zones, cc());
        let p = evaluate(&st, Instant::now(), at(NOON));
        assert_eq!(status_write(&p).unwrap()[4], 1);
        assert!(p.log[0].contains("MyZone 2 -> 1"));
        // Already on the right zone: nothing to do.
        let st = bus(&s(true, MODE_COOL, 22.0, 1), &zones, cc());
        assert!(evaluate(&st, Instant::now(), at(NOON)).writes.is_empty());
        // Heating looks the other way.
        let zones = [
            z(1, true, 100, true, 22.0, Some(21.0)),
            z(2, true, 100, true, 22.0, Some(18.5)),
        ];
        let st = bus(&s(true, MODE_HEAT, 22.0, 1), &zones, cc());
        assert_eq!(
            status_write(&evaluate(&st, Instant::now(), at(NOON))).unwrap()[4],
            2
        );
        // No zone needs it: MyZone unchanged.
        let zones = [z(1, true, 100, true, 22.0, Some(23.0))];
        let st = bus(&s(true, MODE_HEAT, 22.0, 1), &zones, cc());
        assert!(evaluate(&st, Instant::now(), at(NOON)).writes.is_empty());
    }

    #[test]
    fn climate_control_only_runs_when_on_and_cooling_or_heating() {
        let zones = [
            z(1, true, 100, true, 22.0, Some(25.0)),
            z(2, true, 100, true, 22.0, Some(22.0)),
        ];
        for status in [s(false, MODE_COOL, 22.0, 2), s(true, MODE_VENT, 22.0, 2)] {
            let st = bus(&status, &zones, cc());
            assert!(evaluate(&st, Instant::now(), at(NOON)).writes.is_empty());
            assert!(!running(&st, Instant::now()).climate_control);
        }
        let st = bus(&s(true, MODE_COOL, 22.0, 2), &zones, AppState::default());
        assert!(evaluate(&st, Instant::now(), at(NOON)).writes.is_empty());
    }

    fn my_auto(cooling: bool) -> AppState {
        AppState {
            my_auto_enabled: true,
            my_auto_selected: true,
            my_auto_cooling: cooling,
            ..AppState::default() // cool 24, heat 20
        }
    }

    #[test]
    fn my_auto_switches_to_cool_for_the_hottest_zone() {
        let zones = [
            z(1, true, 100, true, 20.0, Some(24.5)), // ≥ 24.5: too hot
            z(2, true, 100, true, 20.0, Some(26.0)), // hottest
            z(3, true, 100, false, 20.0, None),
        ];
        let st = bus(&s(true, MODE_HEAT, 20.0, 1), &zones, my_auto(false));
        let p = evaluate(&st, Instant::now(), at(NOON));
        let sw = status_write(&p).unwrap();
        assert_eq!((sw[1], sw[3], sw[4]), (MODE_COOL, wire(24.0), 2));
        assert!(p.app.as_ref().unwrap().my_auto_cooling);
        // Every sensor zone's setpoint follows the cool target; not zone 3.
        let zw = zone_writes(&p);
        assert_eq!(zw.len(), 2);
        assert!(zw.iter().all(|r| r.payload[3] == wire(24.0)));
        assert!(p.log.iter().any(|l| l.contains("switching to cool")));
    }

    #[test]
    fn my_auto_switches_to_heat_for_the_coldest_zone() {
        let zones = [
            z(1, true, 100, true, 24.0, Some(19.5)),
            z(2, true, 100, true, 24.0, Some(18.0)), // coldest
        ];
        let st = bus(&s(true, MODE_COOL, 24.0, 1), &zones, my_auto(true));
        let p = evaluate(&st, Instant::now(), at(NOON));
        let sw = status_write(&p).unwrap();
        assert_eq!((sw[1], sw[3], sw[4]), (MODE_HEAT, wire(20.0), 2));
        assert!(!p.app.unwrap().my_auto_cooling);
    }

    #[test]
    fn a_sensor_zone_with_no_reading_yet_is_not_a_cold_room() {
        // A sensor that has not sent a reading reports 0.0 (aa_interop 8.4).
        let zones = [
            z(1, true, 100, true, 24.0, Some(23.5)),
            z(2, true, 100, true, 24.0, Some(23.5)),
            z(3, true, 100, true, 24.0, Some(0.0)),
        ];
        let st = bus(&s(true, MODE_COOL, 24.0, 1), &zones, my_auto(true));
        let p = evaluate(&st, Instant::now(), at(NOON));
        assert!(!p.log.iter().any(|l| l.contains("switching to heat")));
        assert!(status_write(&p).is_none_or(|sw| sw[1] == MODE_COOL));
    }

    #[test]
    fn my_auto_ties_stay_in_mode_and_in_range_keeps_it() {
        let zones = [
            z(1, true, 100, true, 24.0, Some(27.0)), // too hot
            z(2, true, 100, true, 24.0, Some(18.0)), // too cold
        ];
        let st = bus(&s(true, MODE_HEAT, 20.0, 2), &zones, my_auto(false));
        let p = evaluate(&st, Instant::now(), at(NOON));
        // Status already heat / 20 °C / coldest zone: no status write needed.
        assert_eq!(status_write(&p), None);
        assert!(p.app.is_none(), "still heating");
        assert!(zone_writes(&p).iter().all(|r| r.payload[3] == wire(20.0)));
        assert!(p.log.iter().any(|l| l.contains("unverified")));
        // Same tie while cooling stays cooling, MyZone the hottest.
        let st = bus(&s(true, MODE_COOL, 20.0, 2), &zones, my_auto(true));
        let sw = status_write(&evaluate(&st, Instant::now(), at(NOON))).unwrap();
        assert_eq!((sw[1], sw[3], sw[4]), (MODE_COOL, wire(24.0), 1));
        // All in range: keep the sub-mode and its target, MyZone untouched.
        let zones = [z(1, true, 100, true, 24.0, Some(22.0))];
        let st = bus(&s(true, MODE_COOL, 22.0, 1), &zones, my_auto(true));
        let p = evaluate(&st, Instant::now(), at(NOON));
        let sw = status_write(&p).unwrap();
        assert_eq!((sw[1], sw[3], sw[4]), (MODE_COOL, wire(24.0), 1));
    }

    #[test]
    fn my_auto_without_sensors_leaves_my_zone_and_resets_bad_targets() {
        let zones = [z(1, true, 100, false, 22.0, None)];
        let app = AppState {
            my_auto_cool_target: 21.0, // gap < 4: invalid
            ..my_auto(true)
        };
        let st = bus(&s(true, MODE_COOL, 22.0, 0), &zones, app);
        let p = evaluate(&st, Instant::now(), at(NOON));
        let a = p.app.as_ref().unwrap();
        assert_eq!((a.my_auto_cool_target, a.my_auto_heat_target), (24.0, 20.0));
        let sw = status_write(&p).unwrap();
        assert_eq!((sw[3], sw[4]), (wire(24.0), 0));
        assert!(zone_writes(&p).is_empty());
    }

    fn quiet() -> AppState {
        AppState {
            quiet_night_enabled: true,
            climate_control_enabled: true,
            ..AppState::default()
        }
    }

    fn quiet_zones() -> [String; 3] {
        [
            z(1, true, 100, true, 23.0, Some(23.5)),
            z(2, true, 40, false, 23.0, None), // open percent zone
            z(3, false, 0, false, 23.0, None), // closed percent zone
        ]
    }

    /// The zones once quiet night's writes are reflected.
    fn night_zones() -> [String; 3] {
        [
            z(1, true, 100, true, 16.0, Some(23.5)),
            z(2, true, 100, false, 23.0, None),
            z(3, false, 0, false, 23.0, None),
        ]
    }

    #[test]
    fn quiet_night_window_boundaries() {
        let status = s(true, MODE_COOL, 23.0, 0);
        let st = bus(&status, &quiet_zones(), quiet());
        // 21:59: not yet (climate control may still act).
        let p = evaluate(&st, Instant::now(), at(21 * 60 + 59));
        assert!(!p.app.as_ref().is_some_and(|a| a.quiet_night_running));
        // 22:00: starts.
        let p = evaluate(&st, Instant::now(), at(QUIET_START));
        let app = p.app.clone().unwrap();
        assert!(app.quiet_night_running);
        let sw = status_write(&p).unwrap();
        assert_eq!(
            (sw[1], sw[3]),
            (MODE_VENT, QUIET_SET_TEMP),
            "fan only; MyZone 0 so 16 °C"
        );
        let zw = zone_writes(&p);
        assert_eq!(zw.len(), 2);
        assert_eq!(zw[0].payload[3], QUIET_SET_TEMP); // sensor zone 16 °C
        assert_eq!(zw[1].payload[1], 0x80 | 100); // open percent zone 100 %
        assert!(p.log[0].contains("quiet night: started"));

        // 05:59: still running; climate control paused, nothing written.
        let st = BusState {
            app: app.clone(),
            ..bus(&s(true, MODE_VENT, 16.0, 0), &night_zones(), quiet())
        };
        assert!(running(&st, Instant::now()).quiet_night);
        let p = evaluate(&st, Instant::now(), at(QUIET_END - 1));
        // The start is reflected: the transition completes, nothing written.
        assert!(p.writes.is_empty());
        let app = p.app.unwrap();
        assert!(app.quiet_night_running && app.quiet_night_transition.is_none());
        let st = BusState { app, ..st };

        // 06:00: restored (mode, setpoint), unit left on.
        let p = evaluate(&st, Instant::now(), at(QUIET_END));
        let sw = status_write(&p).unwrap();
        assert_eq!((sw[0], sw[1], sw[3]), (1, MODE_COOL, wire(23.0)));
        assert!(!p.app.as_ref().unwrap().quiet_night_running);
        assert!(p.app.unwrap().quiet_night_saved.is_none());
    }

    fn quiet_with(f: impl FnOnce(&mut crate::state::SleepSaverSettings)) -> AppState {
        let mut app = quiet();
        f(&mut app.sleep_saver);
        app
    }

    #[test]
    fn quiet_night_window_is_configurable() {
        let app = quiet_with(|c| {
            c.start = 23 * 60 + 30;
            c.end = 5 * 60;
        });
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &quiet_zones(), app.clone());
        let p = evaluate(&st, Instant::now(), at(23 * 60 + 29));
        assert!(!p.app.is_some_and(|a| a.quiet_night_running));
        let p = evaluate(&st, Instant::now(), at(23 * 60 + 30));
        let started = p.app.unwrap();
        assert!(started.quiet_night_running);
        assert!(p.log[0].contains("until 05:00"), "{:?}", p.log);
        let st = BusState {
            app: started,
            ..bus(&s(true, MODE_VENT, 16.0, 0), &night_zones(), app)
        };
        let p = evaluate(&st, Instant::now(), at(4 * 60 + 59));
        assert!(p.app.unwrap().quiet_night_running);
        let p = evaluate(&st, Instant::now(), at(5 * 60));
        assert!(!p.app.unwrap().quiet_night_running);
        // A window within one day works too.
        let c = crate::state::SleepSaverSettings {
            start: 60,
            end: 120,
            ..Default::default()
        };
        assert!(!c.in_window(59) && c.in_window(60) && c.in_window(119) && !c.in_window(120));
    }

    #[test]
    fn quiet_night_waits_until_cool_enough() {
        let warm = [
            z(1, true, 100, true, 23.0, Some(23.6)),
            z(2, true, 40, false, 23.0, None),
            z(3, false, 0, true, 23.0, Some(30.0)), // closed: ignored
        ];
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &warm, quiet());
        let p = evaluate(&st, Instant::now(), at(QUIET_START));
        assert!(!p.app.as_ref().is_some_and(|a| a.quiet_night_running));
        assert!(status_write(&p).is_none_or(|w| w[1] == MODE_COOL));
        // Within 0.5 °C: starts.
        let ok = [
            z(1, true, 100, true, 23.0, Some(23.5)),
            z(2, true, 40, false, 23.0, None),
            z(3, false, 0, true, 23.0, Some(30.0)),
        ];
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &ok, quiet());
        let p = evaluate(&st, Instant::now(), at(QUIET_START + 90));
        let app = p.app.unwrap();
        assert!(app.quiet_night_running);
        assert_eq!(app.quiet_night_switched, Some(QUIET_START as u32 + 90));
    }

    #[test]
    fn quiet_night_resumes_cooling_when_too_warm_and_comes_back() {
        let t0 = QUIET_START;
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &quiet_zones(), quiet());
        let started = evaluate(&st, Instant::now(), at(t0)).app.unwrap();
        // Overnight zone 1 warms to 1.5 °C above its 23 °C setpoint.
        let warm = [
            z(1, true, 100, true, 16.0, Some(24.5)),
            z(2, true, 100, false, 23.0, None),
            z(3, false, 0, false, 23.0, None),
        ];
        let night = |app: AppState, zones: &[String], status: &str| BusState {
            app,
            ..bus(status, zones, quiet())
        };
        let mut started = started;
        started.quiet_night_transition = None;
        let st = night(started.clone(), &warm, &s(true, MODE_VENT, 16.0, 0));
        // Within 20 minutes of the switch: waits.
        let p = evaluate(&st, Instant::now(), at(t0 + 19));
        assert!(p.app.is_none_or(|a| a.quiet_night_running));
        // After 20 minutes: previous settings restored, night still on.
        let p = evaluate(&st, Instant::now(), at(t0 + 20));
        let sw = status_write(&p).unwrap();
        assert_eq!((sw[1], sw[3]), (MODE_COOL, wire(23.0)));
        assert_eq!(zone_writes(&p)[0].payload[3], wire(23.0));
        assert!(
            p.log.iter().any(|l| l.contains("cooling resumed")),
            "{:?}",
            p.log
        );
        let mut cooling = p.app.unwrap();
        assert!(!cooling.quiet_night_running && cooling.quiet_night_enabled);
        assert_eq!(cooling.quiet_night_switched, Some(t0 as u32 + 20));
        cooling.quiet_night_transition = None;
        // Cool again 10 minutes later: waits for the minimum time.
        let st = night(cooling, &quiet_zones(), &s(true, MODE_COOL, 23.0, 0));
        let p = evaluate(&st, Instant::now(), at(t0 + 30));
        assert!(!p.app.is_some_and(|a| a.quiet_night_running));
        let p = evaluate(&st, Instant::now(), at(t0 + 40));
        let app = p.app.clone().unwrap();
        assert!(app.quiet_night_running);
        assert_eq!(status_write(&p).unwrap()[1], MODE_VENT);
        // The window's end clears the switch time.
        let mut app = app;
        app.quiet_night_transition = None;
        let st = night(app, &night_zones(), &s(true, MODE_VENT, 16.0, 0));
        let p = evaluate(&st, Instant::now(), at(QUIET_END));
        assert_eq!(p.app.unwrap().quiet_night_switched, None);
    }

    #[test]
    fn quiet_night_room_overrides() {
        use crate::state::RoomSettings;
        // Zone 1 (living room) ignored, zone 2 (bedroom) resumes at 1.0 °C.
        let rooms = |c: &mut crate::state::SleepSaverSettings| {
            c.rooms.insert(
                1,
                RoomSettings {
                    ignore: true,
                    ..Default::default()
                },
            );
            c.rooms.insert(
                2,
                RoomSettings {
                    too_warm: Some(1.0),
                    ..Default::default()
                },
            );
        };
        let app = quiet_with(rooms);
        // The warm living room does not delay the start.
        let zones = [
            z(1, true, 100, true, 23.0, Some(26.0)),
            z(2, true, 100, true, 23.0, Some(23.2)),
        ];
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &zones, app.clone());
        let p = evaluate(&st, Instant::now(), at(QUIET_START));
        let mut started = p.app.unwrap();
        assert!(started.quiet_night_running);
        started.quiet_night_transition = None;
        // Overnight: bedroom 1.0 °C over its 23 °C → cooling resumes.
        let night = |m4: f32| {
            [
                z(1, true, 100, true, 16.0, Some(27.0)),
                z(2, true, 100, true, 16.0, Some(m4)),
            ]
        };
        let st = BusState {
            app: started.clone(),
            ..bus(&s(true, MODE_VENT, 16.0, 0), &night(23.9), app.clone())
        };
        let p = evaluate(&st, Instant::now(), at(QUIET_START + 30));
        assert!(
            p.app.is_none_or(|a| a.quiet_night_running),
            "0.9 over: stays"
        );
        let st = BusState {
            app: started,
            ..bus(&s(true, MODE_VENT, 16.0, 0), &night(24.0), app)
        };
        let p = evaluate(&st, Instant::now(), at(QUIET_START + 30));
        assert!(!p.app.unwrap().quiet_night_running);
        assert!(
            p.log.iter().any(|l| l.contains("z2 24.0/23.0")),
            "{:?}",
            p.log
        );
    }

    #[test]
    fn quiet_night_low_fan_keeps_cooling() {
        let app = quiet_with(|c| c.night_mode = NightMode::LowFan);
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &quiet_zones(), app);
        let p = evaluate(&st, Instant::now(), at(QUIET_START));
        let sw = status_write(&p).unwrap();
        assert_eq!(
            (sw[1], sw[2], sw[3]),
            (MODE_COOL, FAN_LOW_SPEED, wire(23.0))
        );
        assert!(zone_writes(&p).is_empty());
        assert!(p.log[0].contains("cooling on low fan"), "{:?}", p.log);
        let app = p.app.unwrap();
        assert!(app.quiet_night_running);
        // Restored to the previous fan (3, high) at the end.
        let mut app = app;
        app.quiet_night_transition = None;
        // Overnight: cooling on low fan (fan 1).
        let st = BusState {
            app,
            ..bus("0703abcde050101012e000100", &quiet_zones(), quiet())
        };
        let p = evaluate(&st, Instant::now(), at(QUIET_END));
        assert_eq!(status_write(&p).unwrap()[2], 3);
    }

    #[test]
    fn quiet_night_restores_zones_and_respects_off() {
        let st = bus(&s(true, MODE_COOL, 23.0, 1), &quiet_zones(), quiet());
        let started = evaluate(&st, Instant::now(), at(23 * 60));
        // MyZone set: system setpoint untouched.
        assert_eq!(status_write(&started).unwrap()[3], wire(23.0));
        let app = started.app.unwrap();
        // Overnight the zones changed and the user turned the unit off.
        let night = [
            z(1, true, 100, true, 16.0, Some(24.0)),
            z(2, true, 100, false, 23.0, None),
            z(3, false, 0, false, 23.0, None),
        ];
        let st = BusState {
            app,
            ..bus(&s(false, MODE_VENT, 23.0, 1), &night, quiet())
        };
        let p = evaluate(&st, Instant::now(), at(QUIET_END + 1));
        let sw = status_write(&p).unwrap();
        assert_eq!((sw[0], sw[1]), (0, MODE_COOL), "stays off, mode restored");
        let zw = zone_writes(&p);
        assert_eq!(zw.len(), 2);
        assert_eq!(zw[0].payload[3], wire(23.0)); // zone 1 setpoint back
        assert_eq!(zw[1].payload[1], 0x80 | 40); // zone 2 back to 40 %
    }

    #[test]
    fn quiet_night_needs_cooling_and_ends_when_disabled() {
        let st = bus(&s(true, MODE_HEAT, 23.0, 0), &quiet_zones(), quiet());
        let p = evaluate(&st, Instant::now(), at(23 * 60));
        assert!(!p.app.is_some_and(|a| a.quiet_night_running));
        let st = bus(&s(false, MODE_COOL, 23.0, 0), &quiet_zones(), quiet());
        assert!(evaluate(&st, Instant::now(), at(23 * 60)).writes.is_empty());
        // Disabled while running: restored at once.
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &quiet_zones(), quiet());
        let mut app = evaluate(&st, Instant::now(), at(23 * 60)).app.unwrap();
        app.quiet_night_enabled = false;
        let st = BusState {
            app,
            ..bus(&s(true, MODE_VENT, 16.0, 0), &night_zones(), quiet())
        };
        let p = evaluate(&st, Instant::now(), at(23 * 60 + 5));
        assert_eq!(status_write(&p).unwrap()[1], MODE_COOL);
        assert!(!p.app.unwrap().quiet_night_running);
    }

    fn hiding(o: &str, st: BusState) -> BusState {
        BusState {
            offered: Offered::parse(o).unwrap(),
            ..st
        }
    }

    #[test]
    fn hidden_features_do_not_run_but_keep_their_settings() {
        // Climate control on in the state file, but not offered.
        let zones = [
            z(1, true, 100, true, 22.0, Some(25.0)),
            z(2, true, 100, true, 22.0, Some(23.0)),
        ];
        let st = hiding(
            "myauto, quiet_night",
            bus(&s(true, MODE_COOL, 22.0, 2), &zones, cc()),
        );
        let p = evaluate(&st, Instant::now(), at(NOON));
        assert!(p.writes.is_empty() && p.app.is_none(), "{p:?}");
        assert!(!running(&st, Instant::now()).climate_control);

        // MyAuto selected, but not offered.
        let zones = [z(1, true, 100, true, 20.0, Some(26.0))];
        let st = hiding(
            "climate_control, quiet_night",
            bus(&s(true, MODE_HEAT, 20.0, 1), &zones, my_auto(false)),
        );
        let p = evaluate(&st, Instant::now(), at(NOON));
        assert!(p.writes.is_empty() && p.app.is_none(), "{p:?}");
        assert!(!running(&st, Instant::now()).my_auto);

        // Quiet night enabled, not offered: does not start.
        // (The fixture also enables climate control; hide that too.)
        let st = hiding(
            "myauto",
            bus(&s(true, MODE_COOL, 23.0, 0), &quiet_zones(), quiet()),
        );
        let p = evaluate(&st, Instant::now(), at(23 * 60));
        assert!(p.writes.is_empty() && p.app.is_none(), "{p:?}");
    }

    #[test]
    fn hiding_a_running_quiet_night_restores_and_keeps_it_enabled() {
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &quiet_zones(), quiet());
        let app = evaluate(&st, Instant::now(), at(23 * 60)).app.unwrap();
        assert!(app.quiet_night_running);
        let st = hiding(
            "climate_control, myauto",
            BusState {
                app,
                ..bus(&s(true, MODE_VENT, 16.0, 0), &night_zones(), quiet())
            },
        );
        let p = evaluate(&st, Instant::now(), at(23 * 60 + 5));
        assert_eq!(status_write(&p).unwrap()[1], MODE_COOL);
        let app = p.app.unwrap();
        assert!(!app.quiet_night_running);
        // The saved setting is kept for when it is offered again.
        assert!(app.quiet_night_enabled);
    }

    #[test]
    fn unavailable_fan_settings_fall_back() {
        let zones = eight([true; 8], [24.0; 8]);
        // The unit is on auto fan, but has none (config): low.
        let auto = sf(true, MODE_COOL, FAN_AUTO, 24.0, 0);
        let mut st = bus(&auto, &zones, AppState::default());
        assert!(status_write(&evaluate(&st, Instant::now(), at(NOON))).is_none());
        st.offered.auto_fan = AutoFan::Off;
        let p = evaluate(&st, Instant::now(), at(NOON));
        assert_eq!(status_write(&p).map(|p| p[2]), Some(FAN_LOW));
        // MyFan was running when it was taken out of features: the unit's
        // auto fan (or low), and it is no longer selected.
        let medium = sf(true, MODE_COOL, FAN_MEDIUM, 24.0, 0);
        let mut st = bus(&medium, &zones, myfan());
        st.offered.my_fan = false;
        let p = evaluate(&st, Instant::now(), at(NOON));
        assert_eq!(status_write(&p).map(|p| p[2]), Some(FAN_AUTO));
        let app = p.app.unwrap();
        assert!(!app.my_fan_selected && app.my_fan_enabled);
        st.offered.auto_fan = AutoFan::Off;
        let p = evaluate(&st, Instant::now(), at(NOON));
        assert_eq!(status_write(&p).map(|p| p[2]), Some(FAN_LOW));
    }

    #[test]
    fn offered_parses_and_names_hidden_features() {
        assert_eq!(
            Offered::parse("climate_control,myauto,quiet_night,my_fan"),
            Ok(Offered::default())
        );
        let o = Offered::parse(" quiet_night ,, ").unwrap();
        assert_eq!(o.hidden(), ["climate_control", "myauto", "my_fan"]);
        assert!(Offered::parse("myfan").is_err());
        assert!(Offered::parse("MyAuto").is_err());
        assert!(Offered::default().hidden().is_empty());
    }

    #[test]
    fn quiet_night_waits_for_a_synchronised_clock() {
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &quiet_zones(), quiet());
        // Unknown time: does not start.
        let p = evaluate(&st, Instant::now(), None);
        assert!(!p.app.is_some_and(|a| a.quiet_night_running));
        // Running and the clock becomes unknown: keeps running...
        let app = evaluate(&st, Instant::now(), at(23 * 60)).app.unwrap();
        let st = BusState {
            app,
            ..bus(&s(true, MODE_VENT, 16.0, 0), &night_zones(), quiet())
        };
        let p = evaluate(&st, Instant::now(), None);
        assert!(p.writes.is_empty());
        let app = p.app.unwrap(); // only the completed start transition
        assert!(app.quiet_night_running && app.quiet_night_transition.is_none());
        let st = BusState { app, ..st };
        // ...but disabling still restores at once.
        let mut app = st.app.clone();
        app.quiet_night_enabled = false;
        let st = BusState { app, ..st };
        assert_eq!(
            status_write(&evaluate(&st, Instant::now(), None)).unwrap()[1],
            MODE_COOL
        );
    }

    #[test]
    fn dropped_quiet_night_writes_are_reissued() {
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &quiet_zones(), quiet());
        let app = evaluate(&st, Instant::now(), at(23 * 60)).app.unwrap();
        assert_eq!(app.quiet_night_transition.as_ref().unwrap().steps.len(), 3);
        // Nothing reflected, nothing pending (the session dropped them).
        let st = BusState { app, ..st };
        let p = evaluate(&st, Instant::now(), at(23 * 60 + 1));
        assert_eq!(status_write(&p).unwrap()[1], MODE_VENT);
        assert_eq!(zone_writes(&p).len(), 2);
        assert!(p.log.iter().any(|l| l.contains("reissuing")));
        // Still on their way (pending): wait, write nothing.
        let mut st = BusState {
            app: p.app.clone().unwrap(),
            ..st
        };
        for r in &p.writes {
            st.pending.insert(
                crate::session::key_of(r),
                crate::bridge::Pending {
                    record: *r,
                    seq: 1,
                    accepted: Instant::now(),
                    confirmed: false,
                },
            );
        }
        let p = evaluate(&st, Instant::now(), at(23 * 60 + 2));
        assert!(p.writes.is_empty());
        assert_eq!(p.app.unwrap().quiet_night_transition.unwrap().attempts, 2);
    }

    #[test]
    fn transition_leaves_user_changes_alone_and_gives_up() {
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &quiet_zones(), quiet());
        let app = evaluate(&st, Instant::now(), at(23 * 60)).app.unwrap();
        // The user switched to heat and changed the zones meanwhile: none of
        // quiet night's writes is reissued over that.
        let changed = [
            z(1, true, 100, true, 21.0, Some(26.0)),
            z(2, true, 70, false, 23.0, None),
            z(3, false, 0, false, 23.0, None),
        ];
        let st = BusState {
            app: app.clone(),
            ..bus(&s(true, MODE_HEAT, 23.0, 0), &changed, quiet())
        };
        let p = evaluate(&st, Instant::now(), at(23 * 60 + 1));
        assert!(p.writes.is_empty());
        assert!(p.app.unwrap().quiet_night_transition.is_none());
        // Never reflected and never dropped (always pending): give up.
        let mut app = app;
        app.quiet_night_transition.as_mut().unwrap().attempts = TRANSITION_ATTEMPTS;
        let mut st = BusState {
            app,
            ..bus(&s(true, MODE_COOL, 23.0, 0), &quiet_zones(), quiet())
        };
        let w = write((7, 0xabcde), SystemStatus::REG, [1, 3, 3, 32, 0, 1, 0]);
        st.pending.insert(
            crate::session::key_of(&w),
            crate::bridge::Pending {
                record: w,
                seq: 1,
                accepted: Instant::now(),
                confirmed: false,
            },
        );
        let p = evaluate(&st, Instant::now(), at(23 * 60 + 2));
        assert!(p.log.iter().any(|l| l.contains("giving up")));
        assert!(p.app.unwrap().quiet_night_transition.is_none());
    }

    #[test]
    fn my_auto_waits_for_the_quiet_night_restore() {
        let app = AppState {
            quiet_night_enabled: true,
            ..my_auto(true)
        };
        let st = bus(&s(true, MODE_COOL, 24.0, 0), &quiet_zones(), app);
        let app = evaluate(&st, Instant::now(), at(23 * 60)).app.unwrap();
        // Overnight: quiet values reflected, fan changed by the user.
        let night = format!(
            "0703abcde05{:02x}{:02x}01{:02x}000100",
            1, MODE_VENT, QUIET_SET_TEMP
        );
        let st = BusState {
            app,
            ..bus(&night, &night_zones(), AppState::default())
        };
        let st = BusState {
            app: evaluate(&st, Instant::now(), at(QUIET_START + 10))
                .app
                .unwrap_or(st.app.clone()),
            ..st
        };
        assert!(st.app.quiet_night_transition.is_none(), "start completed");
        // 06:00: only the restore is written, fan back to the saved high.
        let p = evaluate(&st, Instant::now(), at(QUIET_END));
        let sw = status_write(&p).unwrap();
        assert_eq!((sw[1], sw[2]), (MODE_COOL, 3));
        assert_eq!(
            p.writes
                .iter()
                .filter(|r| r.register == SystemStatus::REG)
                .count(),
            1
        );
        // Next round, restore still pending: MyAuto does not write yet.
        let mut st = BusState {
            app: p.app.unwrap(),
            ..st
        };
        for r in &p.writes {
            st.pending.insert(
                crate::session::key_of(r),
                crate::bridge::Pending {
                    record: *r,
                    seq: 1,
                    accepted: Instant::now(),
                    confirmed: false,
                },
            );
        }
        assert!(evaluate(&st, Instant::now(), at(QUIET_END + 1))
            .writes
            .is_empty());
    }

    #[test]
    fn stopping_supersedes_an_unfinished_start() {
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &quiet_zones(), quiet());
        let app = evaluate(&st, Instant::now(), at(23 * 60)).app.unwrap();
        assert!(!app.quiet_night_transition.as_ref().unwrap().restore);
        // Only the status change got through; zones still unchanged, and
        // nothing pending (dropped). Then 06:00 arrives.
        let st = BusState {
            app,
            ..bus(&s(true, MODE_VENT, 16.0, 0), &quiet_zones(), quiet())
        };
        let p = evaluate(&st, Instant::now(), at(QUIET_END));
        // No fan-only/16 °C reissue: the restore replaces the start.
        assert!(p
            .log
            .iter()
            .any(|l| l.contains("stopping before its start completed")));
        let sw = status_write(&p).unwrap();
        assert_eq!((sw[1], sw[3]), (MODE_COOL, wire(23.0)));
        assert!(zone_writes(&p)
            .iter()
            .all(|r| r.payload[3] != QUIET_SET_TEMP));
        let app = p.app.unwrap();
        assert!(!app.quiet_night_running);
        assert!(app.quiet_night_transition.unwrap().restore);
        // Disabling mid-start does the same.
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &quiet_zones(), quiet());
        let mut app = evaluate(&st, Instant::now(), at(23 * 60)).app.unwrap();
        app.quiet_night_enabled = false;
        let st = BusState { app, ..st };
        let p = evaluate(&st, Instant::now(), at(23 * 60 + 1));
        assert!(p
            .writes
            .iter()
            .all(|r| r.payload[1] != MODE_VENT || r.register != SystemStatus::REG));
        assert!(!p.app.unwrap().quiet_night_running);
    }

    #[test]
    fn time_before_a_re_arm_never_counts() {
        // The controller stalled for 60 s; the timer was re-armed near the
        // end of that gap. The new generation is not due straight away.
        let mut clock = TimerClock::default();
        let mut app = AppState::default();
        set_off(&mut app, 1);
        clock.advance(&app, 0);
        set_off(&mut app, 1);
        assert!(!clock.advance(&app, 60).any());
    }

    #[test]
    fn stopping_restores_every_key_a_superseded_start_touched() {
        // Start accepted, pending entries since expired, mirror unchanged
        // (writes still buffered, e.g. across a reconnect). Then 06:00.
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &quiet_zones(), quiet());
        let app = evaluate(&st, Instant::now(), at(23 * 60)).app.unwrap();
        let st = BusState { app, ..st };
        let p = evaluate(&st, Instant::now(), at(QUIET_END));
        // The mirror already shows the saved values, yet every key is
        // rewritten so the restore lands after the buffered start writes.
        assert_eq!(status_write(&p).unwrap()[1], MODE_COOL);
        assert_eq!(zone_writes(&p).len(), 2);
        assert!(p.app.unwrap().quiet_night_transition.unwrap().restore);
    }

    #[test]
    fn a_fresh_pending_write_is_waited_for_even_if_the_mirror_matches() {
        let st = bus(&s(true, MODE_COOL, 23.0, 0), &quiet_zones(), quiet());
        let p = evaluate(&st, Instant::now(), at(23 * 60));
        let mut st = BusState {
            app: p.app.unwrap(),
            ..st
        };
        // A fresh pending write for the status register...
        let t = st.app.quiet_night_transition.clone().unwrap();
        let step = &t.steps[0];
        let w = write((7, 0xabcde), step.register, step.target);
        st.pending.insert(
            crate::session::key_of(&w),
            crate::bridge::Pending {
                record: w,
                seq: 1,
                accepted: Instant::now(),
                confirmed: false,
            },
        );
        // ...while the mirror already shows its target: keep waiting.
        let st = BusState {
            app: st.app.clone(),
            pending: st.pending.clone(),
            ..bus(&s(true, MODE_VENT, 16.0, 0), &night_zones(), quiet())
        };
        let p = evaluate(&st, Instant::now(), at(23 * 60 + 1));
        let left = p
            .app
            .map(|a| a.quiet_night_transition)
            .unwrap_or(st.app.quiet_night_transition.clone());
        assert!(
            left.unwrap()
                .steps
                .iter()
                .any(|s| s.register == SystemStatus::REG),
            "still waiting"
        );
    }

    #[test]
    fn quiet_night_pauses_my_auto() {
        let app = AppState {
            quiet_night_enabled: true,
            ..my_auto(true)
        };
        let st = bus(&s(true, MODE_COOL, 24.0, 0), &quiet_zones(), app);
        let p = evaluate(&st, Instant::now(), at(22 * 60 + 30));
        let app = p.app.unwrap();
        assert!(app.quiet_night_running);
        let st = BusState {
            app,
            ..bus(
                &s(true, MODE_VENT, 16.0, 0),
                &night_zones(),
                AppState::default(),
            )
        };
        let r = running(&st, Instant::now());
        assert!(r.quiet_night && !r.my_auto && !r.climate_control);
        assert!(evaluate(&st, Instant::now(), at(23 * 60)).writes.is_empty());
    }

    // ---------------------------------------------------------- MyFan

    /// Status payload with a given fan.
    fn sf(on: bool, mode: u8, fan: u8, set: f32, my_zone: u8) -> String {
        format!(
            "0703abcde05{:02x}{mode:02x}{fan:02x}{:02x}{my_zone:02x}0100",
            u8::from(on),
            wire(set)
        )
    }

    fn myfan() -> AppState {
        AppState {
            my_fan_enabled: true,
            my_fan_selected: true,
            ..AppState::default()
        }
    }

    /// Eight sensor zones at 25 °C setpoint; `open[i]`, `temp[i]`.
    fn eight(open: [bool; 8], temp: [f32; 8]) -> Vec<String> {
        (0..8)
            .map(|i| z(i as u8 + 1, open[i], 100, true, 25.0, Some(temp[i])))
            .collect()
    }

    /// The fan MyFan sends for this system (None: no write).
    fn fan_for(status: &str, zones: &[String], app: AppState) -> Option<u8> {
        let st = bus(status, zones, app);
        status_write(&evaluate(&st, Instant::now(), at(NOON))).map(|p| p[2])
    }

    #[test]
    fn my_fan_scenarios() {
        let one = [true, false, false, false, false, false, false, false];
        let all = [true; 8];
        let cool_low = sf(true, MODE_COOL, FAN_LOW, 25.0, 0);
        // 1. One zone open, 4 °C too warm: worst-zone floor → high.
        let mut t = [25.0; 8];
        t[0] = 29.0;
        assert_eq!(fan_for(&cool_low, &eight(one, t), myfan()), Some(FAN_HIGH));
        // 2. One zone open at setpoint: low (already low → no write).
        assert_eq!(fan_for(&cool_low, &eight(one, [25.0; 8]), myfan()), None);
        // 3. All open, all 4 °C too warm: high.
        assert_eq!(
            fan_for(&cool_low, &eight(all, [29.0; 8]), myfan()),
            Some(FAN_HIGH)
        );
        // 4. All open, one at setpoint, rest too warm: average 87.5 → high.
        let mut t = [29.0; 8];
        t[0] = 25.0;
        assert_eq!(fan_for(&cool_low, &eight(all, t), myfan()), Some(FAN_HIGH));
        // 5. All open, one too warm, rest at setpoint: floor → high.
        let mut t = [25.0; 8];
        t[3] = 29.0;
        assert_eq!(fan_for(&cool_low, &eight(all, t), myfan()), Some(FAN_HIGH));
        // One zone 0.8 °C too warm: average low, floor → medium.
        let mut t = [25.0; 8];
        t[3] = 25.8;
        assert_eq!(
            fan_for(&cool_low, &eight(all, t), myfan()),
            Some(FAN_MEDIUM)
        );
        // Heating reads the other way: zones too cold need air.
        let heat_low = sf(true, MODE_HEAT, FAN_LOW, 25.0, 0);
        let mut t = [25.0; 8];
        t[0] = 22.0;
        assert_eq!(fan_for(&heat_low, &eight(all, t), myfan()), Some(FAN_HIGH));
        assert_eq!(
            fan_for(&heat_low, &eight(all, [29.0; 8]), myfan()),
            None,
            "too warm when heating: no demand"
        );
        // Auto mode: either way.
        let auto_low = sf(true, MODE_AUTO, FAN_LOW, 25.0, 0);
        assert_eq!(fan_for(&auto_low, &eight(all, t), myfan()), Some(FAN_HIGH));
    }

    #[test]
    fn my_fan_average_has_hysteresis_and_modes_override() {
        // Zones without sensors: 4 × 100 % + 1 × 16 % open, 3 closed:
        // average 52, just above the low limit (50) but inside the margin.
        let mut zs: Vec<String> = (1..=4)
            .map(|n| z(n, true, 100, false, 25.0, None))
            .collect();
        zs.push(z(5, true, 16, false, 25.0, None));
        zs.extend((6..=8).map(|n| z(n, false, 0, false, 25.0, None)));
        assert_eq!(
            fan_for(&sf(true, MODE_COOL, FAN_LOW, 25.0, 0), &zs, myfan()),
            None,
            "stays low"
        );
        assert_eq!(
            fan_for(&sf(true, MODE_COOL, FAN_MEDIUM, 25.0, 0), &zs, myfan()),
            None,
            "stays medium"
        );
        assert_eq!(
            fan_for(&sf(true, MODE_COOL, FAN_HIGH, 25.0, 0), &zs, myfan()),
            Some(FAN_MEDIUM)
        );
        // Vent: open sensor zones want full air.
        let all = [true; 8];
        assert_eq!(
            fan_for(
                &sf(true, MODE_VENT, FAN_LOW, 25.0, 0),
                &eight(all, [25.0; 8]),
                myfan()
            ),
            Some(FAN_HIGH)
        );
        // Dry: low.
        assert_eq!(
            fan_for(
                &sf(true, MODE_DRY, FAN_HIGH, 25.0, 0),
                &eight(all, [29.0; 8]),
                myfan()
            ),
            Some(FAN_LOW)
        );
        // Quiet night running: low.
        let quiet = AppState {
            quiet_night_running: true,
            ..myfan()
        };
        let mut st = bus(
            &sf(true, MODE_VENT, FAN_HIGH, 25.0, 0),
            &eight(all, [29.0; 8]),
            quiet,
        );
        st.app.quiet_night_enabled = true;
        st.app.quiet_night_saved = None;
        let (speed, _) = my_fan_speed(
            &view(&st, Instant::now()).unwrap(),
            &st.app,
            true,
            [1, MODE_VENT, FAN_HIGH, 50, 0, 1, 0],
        );
        assert_eq!(speed, FAN_LOW);
        // Switched off but selected: auto, or low without an auto fan.
        let off = AppState {
            my_fan_enabled: false,
            ..myfan()
        };
        let cool_low = sf(true, MODE_COOL, FAN_LOW, 25.0, 0);
        assert_eq!(
            fan_for(&cool_low, &eight(all, [29.0; 8]), off.clone()),
            Some(FAN_AUTO)
        );
        let cool_high = sf(true, MODE_COOL, FAN_HIGH, 25.0, 0);
        let mut st = bus(&cool_high, &eight(all, [29.0; 8]), off);
        st.offered.auto_fan = AutoFan::Off;
        assert_eq!(
            status_write(&evaluate(&st, Instant::now(), at(NOON))).map(|p| p[2]),
            Some(FAN_LOW)
        );
        // Same once the box has refused auto fan (config `auto`): no more
        // auto fan requests.
        st.offered.auto_fan = AutoFan::Auto;
        st.auto_fan_unsupported = true;
        assert_eq!(
            status_write(&evaluate(&st, Instant::now(), at(NOON))).map(|p| p[2]),
            Some(FAN_LOW)
        );
        // Not selected, or unit off: MyFan does nothing.
        let not_sel = AppState {
            my_fan_selected: false,
            ..myfan()
        };
        assert_eq!(fan_for(&cool_low, &eight(all, [29.0; 8]), not_sel), None);
        assert_eq!(
            fan_for(
                &sf(false, MODE_COOL, FAN_LOW, 25.0, 0),
                &eight(all, [29.0; 8]),
                myfan()
            ),
            None
        );
        // MyZone wants full air even at setpoint.
        let one = [false, true, false, false, false, false, false, false];
        let mz = sf(true, MODE_COOL, FAN_HIGH, 25.0, 2);
        assert_eq!(
            fan_for(&mz, &eight(one, [25.0; 8]), myfan()),
            Some(FAN_LOW),
            "1 of 8 at 100: low"
        );
    }

    #[test]
    fn my_fan_room_weights_cap_the_speed() {
        // Lounge (zone 1) weighs 60, a bedroom (zone 2) 15; low up to 25,
        // medium up to 50.
        let weighted = || {
            let mut app = myfan();
            app.my_fan.weights = [(1, 60.0), (2, 15.0)].into_iter().collect();
            app.my_fan.weight_low_max = 25.0;
            app.my_fan.weight_medium_max = 50.0;
            app
        };
        let cool_low = sf(true, MODE_COOL, FAN_LOW, 25.0, 0);
        let mut t = [25.0; 8];
        t[0] = 29.0;
        t[1] = 29.0;
        let only = |n: usize| {
            let mut o = [false; 8];
            o[n] = true;
            o
        };
        // The bedroom alone, 4 °C too warm: capped at low (no write).
        assert_eq!(fan_for(&cool_low, &eight(only(1), t), weighted()), None);
        assert_eq!(
            fan_for(
                &sf(true, MODE_COOL, FAN_HIGH, 25.0, 0),
                &eight(only(1), t),
                weighted()
            ),
            Some(FAN_LOW),
            "a running high is brought down"
        );
        // The lounge alone: high.
        assert_eq!(
            fan_for(&cool_low, &eight(only(0), t), weighted()),
            Some(FAN_HIGH)
        );
        // The bedroom and zone 3 (default weight 100): high.
        let mut o = only(1);
        o[2] = true;
        assert_eq!(fan_for(&cool_low, &eight(o, t), weighted()), Some(FAN_HIGH));
        // Medium cap: the bedroom plus a room weighing 30 (total 45).
        let mut app = weighted();
        app.my_fan.weights.insert(3, 30.0);
        assert_eq!(fan_for(&cool_low, &eight(o, t), app), Some(FAN_MEDIUM));
        // Defaults (no limits): unchanged behaviour.
        assert_eq!(
            fan_for(&cool_low, &eight(only(1), t), myfan()),
            Some(FAN_HIGH)
        );
    }

    #[test]
    fn my_fan_weights_can_count_damper_percent() {
        // Two zones without sensors, all vent-like demand: zone 1 at 40 %,
        // zone 2 at 100 %, closed rest; weights 50 each; low up to 60.
        let zs: Vec<String> = [(1, true, 40), (2, true, 100)]
            .into_iter()
            .map(|(n, o, pc)| z(n, o, pc, false, 25.0, None))
            .chain((3..=8).map(|n| z(n, false, 0, false, 25.0, None)))
            .collect();
        let app = |by_damper: bool| {
            let mut app = myfan();
            app.my_fan.weights = (1..=8).map(|n| (n, 50.0)).collect();
            app.my_fan.weight_low_max = 60.0;
            app.my_fan.weight_medium_max = 90.0;
            app.my_fan.low_max = 5.0;
            app.my_fan.medium_max = 10.0;
            app.my_fan.weight_by_damper = by_damper;
            app
        };
        let vent_low = sf(true, MODE_VENT, FAN_LOW, 25.0, 0);
        // Fully counted: 100 > 90 → high allowed.
        assert_eq!(fan_for(&vent_low, &zs, app(false)), Some(FAN_HIGH));
        // By damper: 20 + 50 = 70 → at most medium.
        assert_eq!(fan_for(&vent_low, &zs, app(true)), Some(FAN_MEDIUM));
    }

    #[test]
    fn my_fan_shares_my_autos_status_write() {
        let zones = [
            z(1, true, 100, true, 20.0, Some(24.5)),
            z(2, true, 100, true, 20.0, Some(26.0)),
        ];
        let app = AppState {
            my_fan_enabled: true,
            my_fan_selected: true,
            ..my_auto(false)
        };
        let st = bus(&sf(true, MODE_HEAT, FAN_LOW, 20.0, 1), &zones, app);
        let p = evaluate(&st, Instant::now(), at(NOON));
        let statuses: Vec<_> = p
            .writes
            .iter()
            .filter(|r| r.register == SystemStatus::REG)
            .collect();
        assert_eq!(statuses.len(), 1, "one combined status write");
        let s = statuses[0].payload;
        assert_eq!(
            (s[1], s[2]),
            (MODE_COOL, FAN_HIGH),
            "MyAuto's cool and MyFan's high together"
        );
    }

    #[test]
    fn my_fan_settings_are_validated() {
        let mut s = crate::state::MyFanSettings::default();
        assert!(s.valid());
        s.low_max = 80.0;
        assert!(!s.valid(), "low above medium");
        let s = crate::state::MyFanSettings {
            band: 0.0,
            ..Default::default()
        };
        assert!(!s.valid());
        let mut app = AppState {
            my_fan: crate::state::MyFanSettings {
                worst_medium: 3.0, // above worst_high
                ..Default::default()
            },
            ..AppState::default()
        };
        assert!(app.normalize().iter().any(|f| f.contains("MyFan")));
        assert!(app.my_fan.valid());
        let s = crate::state::MyFanSettings {
            weight_low_max: 60.0,
            ..Default::default()
        };
        assert!(!s.valid(), "weight low above medium");
        let mut s = crate::state::MyFanSettings::default();
        s.weights.insert(11, 50.0);
        assert!(!s.valid(), "zone 11");
        let mut s = crate::state::MyFanSettings::default();
        s.weights.insert(3, 101.0);
        assert!(!s.valid(), "weight above 100");
        s.weights.insert(3, 0.0);
        assert!(s.valid());
        assert_eq!((s.weight(3), s.weight(4)), (0.0, 100.0));
    }
}
