//! Connects the session state machine to a byte link and to the API layer.
//!
//! [`Bridge::on_bytes`] is pure: bytes and the current time in, bytes to
//! transmit out. [`run`] is the thin I/O loop that drives it over anything
//! that is `Read + Write` (a serial port, or a mock in tests).
//!
//! The API layer talks to the bus through a [`Handle`]: a snapshot of the
//! register mirror and unit liveness, plus a channel for writes.
//!
//! Rules enforced here, on top of [`Session`]:
//! - listen-only mode never transmits and never touches the session;
//! - only the *latest* Ping in a read is answered, and only if nothing else
//!   followed it (a later frame means the slot is gone, or another tablet is
//!   still on the bus);
//! - a Ping with a bad checksum is not answered;
//! - our own frames read back on a half-duplex adapter are recognised as
//!   echoes, and any other tablet-side frame is counted as foreign.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::frame::{encode, Decoder, DecoderStats, Frame};
use crate::record::{parse_list, Record, DEST_CB, UNIT_AIRCON_RF};
use crate::registers::{SystemStatus, ZoneConfig, ZoneInfo, ZoneState};
use crate::session::{key_of, Event, Phase, RegKey, Session, TaggedWrite};
use crate::state::AppState;
use crate::{log_debug, log_info, log_warn};

/// The original tablet writes at most 63 bytes at a time.
pub const MAX_CHUNK: usize = 63;
/// A wired unit is offline once none of its registers is seen for this long.
pub const OFFLINE_WIRED: Duration = Duration::from_secs(80);
/// Same, for RF/split units (unit type 08).
pub const OFFLINE_RF: Duration = Duration::from_secs(260);
/// Warn when no Ping has been seen for this long.
pub const BUS_SILENT: Duration = Duration::from_secs(5);
/// A frame identical to our last transmission within this window is an echo.
const ECHO_WINDOW: Duration = Duration::from_secs(1);
/// How often [`Bridge::tick`] logs a counter summary.
pub const SUMMARY_INTERVAL: Duration = Duration::from_secs(600);
/// An accepted write counts as the desired value for this long, unless the
/// control box confirms it or the session drops it first.
pub const PENDING_TTL: Duration = Duration::from_secs(30);
/// Minimum gap between repeated warnings about the same condition.
const WARN_INTERVAL: Duration = Duration::from_secs(60);

/// (unit type, unit id)
pub type Unit = (u8, u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxMode {
    /// Never transmit; only observe the bus.
    ListenOnly,
    /// Answer the control box's Pings in place of the tablet.
    Active,
}

/// Counters, for logs and later the API.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub rx_frames: u64,
    pub tx_frames: u64,
    pub pings: u64,
    pub bad_crc: u64,
    /// Bytes outside any frame.
    pub noise_bytes: u64,
    pub truncated_frames: u64,
    pub malformed_frames: u64,
    /// Pings not answered because another frame followed in the same read.
    pub missed_slots: u64,
    /// Our own frames read back from a half-duplex adapter.
    pub echoes: u64,
    /// Tablet-side frames we did not send (another tablet on the bus?).
    pub foreign_tablet_frames: u64,
    /// Inbound records that failed range checks and were not applied.
    pub invalid_records: u64,
    pub writes_queued: u64,
    pub writes_dropped: u64,
    /// Times the serial port was (re)opened after the first.
    pub reconnects: u64,
}

/// Everything the API layer may read.
#[derive(Debug, Clone)]
pub struct BusState {
    pub mode: TxMode,
    /// Session phase; `None` in listen-only mode.
    pub phase: Option<Phase>,
    /// Primary aircon unit, once seen.
    pub unit: Option<Unit>,
    /// `unit` is the one that reported system status (register 05), not a
    /// first guess from any aircon-typed record (type 08 also covers RF
    /// devices).
    pub(crate) unit_confirmed: bool,
    /// Latest valid value of every register.
    pub registers: HashMap<RegKey, Record>,
    /// When each unit's registers were last seen.
    pub last_seen: HashMap<Unit, Instant>,
    pub last_ping: Option<Instant>,
    /// When each unit's registers were first seen.
    pub first_seen: HashMap<Unit, Instant>,
    /// The latest accepted submission per register, until the control box
    /// has confirmed and reflected it. New partial updates build on these so
    /// back-to-back requests do not undo each other.
    pub pending: HashMap<RegKey, Pending>,
    /// Sequence number of the last accepted submission.
    pub(crate) last_seq: u64,
    /// Tablet-side state (names, timers, features), persisted by the daemon.
    pub app: AppState,
    /// Bumped on every change to `app`, so the daemon knows when to save
    /// and re-evaluate the features.
    pub app_version: u64,
    /// Tablet-side features offered to apps (config, set at startup).
    pub offered: crate::features::Offered,
    /// The control box only speaks the legacy XML channel (this session).
    pub legacy: bool,
    /// A legacy box's `<mac>` as received, reported as `system.mid` and
    /// `info.uid` (as the original tablet did); `None` on register boxes.
    pub legacy_mac: Option<String>,
    /// The box refused the unit's automatic fan (fan speed 4).
    pub auto_fan_unsupported: bool,
    /// Local time, set by the daemon every second; `None` while the clock
    /// is not synchronised.
    pub local: Option<crate::features::Local>,
    /// Wireless sensor pairing in progress (web app, register boxes).
    pub pairing: crate::pairing::Pairing,
    /// Zone sensor diagnostics (in memory, since start).
    pub diagnostics: crate::diagnostics::Diagnostics,
    /// Confirmed damper and filter-reset writes (by submission) whose first
    /// report after confirmation did not show them. That report may predate
    /// the write, so only a second one counts as "not taken".
    pub(crate) stale_reports: HashMap<RegKey, u64>,
    pub stats: Stats,
}

/// What a request or feature evaluation wants done: register writes, and
/// optionally a new tablet-side state. Applied all-or-nothing by
/// [`Handle::submit`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    pub writes: Vec<Record>,
    pub app: Option<AppState>,
    /// Lines to log at info level once the plan is applied.
    pub log: Vec<String>,
    /// Lines to log at warn level once the plan is applied.
    pub warnings: Vec<String>,
}

impl From<Vec<Record>> for Plan {
    fn from(writes: Vec<Record>) -> Self {
        Plan {
            writes,
            ..Plan::default()
        }
    }
}

/// The latest accepted submission for a register. Every submission gets a
/// sequence number that travels with it through the command channel and the
/// session (as the write's tag), and only events carrying *this* sequence
/// number change the entry:
/// - confirmed (`getCAN 1` for the `setCAN` carrying it) marks it;
/// - a report reflecting the value after that clears it;
/// - the session dropping it clears it.
///
/// Older submissions' events are ignored, so stale reports, superseded
/// writes and writes still in the channel cannot clear a newer one. Entries
/// older than [`PENDING_TTL`] are ignored as a last resort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pending {
    pub record: Record,
    pub seq: u64,
    pub accepted: Instant,
    /// The box accepted the `setCAN` carrying this submission.
    pub confirmed: bool,
}

/// Does a record from the box show the value we wrote? Compares only the
/// bytes a write sets (status: bytes 0–5; zone: damper byte and setpoint).
fn reflects(write: &Record, read: &Record) -> bool {
    match write.register {
        SystemStatus::REG => write.payload[..6] == read.payload[..6],
        // Filter reset: the filter flag.
        ZoneInfo::REG => write.payload[6] == read.payload[6],
        // Damper limits: min and max.
        ZoneConfig::REG => write.payload[1..3] == read.payload[1..3],
        ZoneState::REG => {
            write.payload[1] == read.payload[1] && write.payload[3] == read.payload[3]
        }
        _ => true,
    }
}

impl BusState {
    /// Does the unit have its own automatic fan? Config `auto_fan`; `auto`
    /// goes by the unit type the box reports (register 02), and counts a
    /// type not in the list, or no report yet, as having one, until the box
    /// refuses auto fan.
    pub fn auto_fan_ok(&self) -> bool {
        match self.offered.auto_fan {
            crate::features::AutoFan::On => true,
            crate::features::AutoFan::Off => false,
            crate::features::AutoFan::Auto => {
                !self.auto_fan_unsupported
                    && self
                        .unit_type()
                        .and_then(crate::features::unit_has_auto_fan)
                        .unwrap_or(true)
            }
        }
    }

    /// The unit type (register 02 byte 0) the primary unit reported.
    pub fn unit_type(&self) -> Option<u8> {
        let (t, u) = self.unit?;
        Some(self.registers.get(&(t, u, 0x02, 0))?.payload[0])
    }

    /// Desired value of a register: a fresh pending write, else the last
    /// confirmed value.
    pub fn desired(&self, key: &RegKey, now: Instant) -> Option<&Record> {
        match self.pending.get(key) {
            Some(p) if now.saturating_duration_since(p.accepted) < PENDING_TTL => Some(&p.record),
            _ => self.registers.get(key),
        }
    }

    fn new(mode: TxMode) -> Self {
        BusState {
            mode,
            phase: None,
            unit: None,
            unit_confirmed: false,
            registers: HashMap::new(),
            last_seen: HashMap::new(),
            last_ping: None,
            first_seen: HashMap::new(),
            pending: HashMap::new(),
            last_seq: 0,
            app: AppState::default(),
            app_version: 0,
            offered: crate::features::Offered::default(),
            legacy: false,
            legacy_mac: None,
            auto_fan_unsupported: false,
            local: None,
            pairing: crate::pairing::Pairing::default(),
            diagnostics: crate::diagnostics::Diagnostics::default(),
            stale_reports: HashMap::new(),
            stats: Stats::default(),
        }
    }

    /// Drop everything learnt under `unit` (a legacy session's placeholder
    /// unit, replaced once the box's `<mac>` arrived).
    fn forget_unit(&mut self, unit: Unit) {
        let other = |k: &RegKey| (k.0, k.1) != unit;
        self.registers.retain(|k, _| other(k));
        self.pending.retain(|k, _| other(k));
        self.stale_reports.retain(|k, _| other(k));
        self.last_seen.remove(&unit);
        self.first_seen.remove(&unit);
        if self.unit == Some(unit) {
            self.unit = None;
            self.unit_confirmed = false;
        }
    }

    /// How long a unit may stay silent before it counts as offline.
    pub fn offline_after(unit_type: u8) -> Duration {
        if unit_type == UNIT_AIRCON_RF {
            OFFLINE_RF
        } else {
            OFFLINE_WIRED
        }
    }

    pub fn is_online(&self, unit: Unit, now: Instant) -> bool {
        self.last_seen
            .get(&unit)
            .is_some_and(|t| now.saturating_duration_since(*t) < Self::offline_after(unit.0))
    }

    /// Range-check and store a record from the box. Returns false if invalid.
    fn observe(&mut self, r: Record, now: Instant) -> bool {
        self.last_seen.insert((r.unit_type, r.uid), now);
        self.first_seen.entry((r.unit_type, r.uid)).or_insert(now);
        if let Err(e) = validate(&r) {
            self.stats.invalid_records += 1;
            log_warn!("invalid record {r} not applied: {e}");
            return false;
        }
        if r.is_aircon() && r.uid != 0 {
            if r.register == SystemStatus::REG && !self.unit_confirmed {
                self.unit = Some((r.unit_type, r.uid));
                self.unit_confirmed = true;
            } else if self.unit.is_none() {
                self.unit = Some((r.unit_type, r.uid));
            }
        }
        let key = key_of(&r);
        if self.unit == Some((r.unit_type, r.uid)) {
            self.diagnostics
                .observe(&r, now, self.app.diagnostics.missing_after());
        }
        // A confirmed filter reset (untested on hardware): log whether the
        // box cleared the warning. As for damper limits below, the first
        // report after confirmation may predate the write, so a warning
        // still shown only counts the second time.
        if r.register == ZoneInfo::REG {
            if let Some(p) = self.pending.get(&key).filter(|p| p.confirmed) {
                let seq = p.seq;
                if r.payload[6] == 0 {
                    log_info!(
                        "filter reset: the control box now reports the filter warning cleared"
                    );
                    self.stale_reports.remove(&key);
                    self.pending.remove(&key);
                } else if self.stale_reports.get(&key) == Some(&seq) {
                    log_warn!(
                        "filter reset: the control box still reports the filter warning after the reset (unverified command)"
                    );
                    self.stale_reports.remove(&key);
                    self.pending.remove(&key);
                } else {
                    self.stale_reports.insert(key, seq);
                }
            }
        }
        // Confirmed damper limits (untested on hardware): log whether the
        // box took them. The first report after confirmation may predate
        // the write (same reply), so a mismatch only counts the second
        // time; a match is cleared by the generic check below.
        if r.register == ZoneConfig::REG {
            if let Some(p) = self.pending.get(&key).filter(|p| p.confirmed) {
                let (zone, want, seq) = (r.payload[0], p.record.payload, p.seq);
                if want[1..3] == r.payload[1..3] {
                    log_info!(
                        "damper limits: zone {zone} now reports min {} max {}",
                        r.payload[1],
                        r.payload[2]
                    );
                    self.stale_reports.remove(&key);
                } else if self.stale_reports.get(&key) == Some(&seq) {
                    log_warn!(
                        "damper limits: zone {zone} still reports min {} max {} after asking for min {} max {} (unverified command)",
                        r.payload[1],
                        r.payload[2],
                        want[1],
                        want[2]
                    );
                    self.stale_reports.remove(&key);
                    self.pending.remove(&key);
                } else {
                    self.stale_reports.insert(key, seq);
                }
            }
        }
        // A report before our write was confirmed may be stale (or the
        // write may still be queued), so only a confirmed write is cleared.
        if self
            .pending
            .get(&key)
            .is_some_and(|p| p.confirmed && reflects(&p.record, &r))
        {
            self.pending.remove(&key);
        }
        self.registers.insert(key, r);
        if let Some((zone, sensor)) = self.pairing.observe(&r, self.unit, now) {
            // A sensor serves one zone.
            let uid = crate::pairing::uid_hex(sensor);
            self.app.paired_sensors.retain(|_, u| *u != uid);
            self.app.paired_sensors.insert(zone, uid);
            self.app_version += 1;
        }
        true
    }
}

fn validate(r: &Record) -> Result<(), String> {
    let res = match r.register {
        SystemStatus::REG => SystemStatus::decode(r).map(drop),
        ZoneState::REG => ZoneState::decode(r).map(drop),
        ZoneInfo::REG => ZoneInfo::decode(r).map(drop),
        ZoneConfig::REG => ZoneConfig::decode(r).map(drop),
        _ => Ok(()),
    };
    res.map_err(|e| format!("{e:?}"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitError {
    /// The request itself was invalid.
    Rejected(String),
    Write(WriteError),
}

impl std::fmt::Display for SubmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SubmitError::Rejected(r) => f.write_str(r),
            SubmitError::Write(e) => e.fmt(f),
        }
    }
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            WriteError::ListenOnly => "ductbridge is in listen-only mode",
            WriteError::NotReady => "bus session is still starting",
            WriteError::NotToControlBox => "internal error: write not addressed to the control box",
            WriteError::Disconnected => "bus loop stopped",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteError {
    /// The daemon is in listen-only mode.
    ListenOnly,
    /// The session has not finished its startup dump yet.
    NotReady,
    /// Writes must be addressed to the control box.
    NotToControlBox,
    /// The bus loop has stopped.
    Disconnected,
}

/// Shared access to the bus for the API layer. Cheap to clone.
#[derive(Clone)]
pub struct Handle {
    state: Arc<Mutex<BusState>>,
    tx: Sender<TaggedWrite>,
}

fn lock(m: &Mutex<BusState>) -> MutexGuard<'_, BusState> {
    // A panic while holding the lock leaves plain data; keep going.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Handle {
    pub fn snapshot(&self) -> BusState {
        lock(&self.state).clone()
    }

    /// Queue a register write for the next free slot. The session merges
    /// writes to the same register and resends until confirmed.
    pub fn queue_write(&self, r: Record) -> Result<(), WriteError> {
        self.submit(Instant::now(), |_| Ok(vec![r].into()))
            .map_err(|e| match e {
                SubmitError::Write(w) => w,
                SubmitError::Rejected(_) => unreachable!(),
            })
    }

    /// The tablet-side state and its version (bumped on every change).
    pub fn app(&self) -> (u64, AppState) {
        let st = lock(&self.state);
        (st.app_version, st.app.clone())
    }

    /// Set the local time (the daemon, every second).
    pub fn set_local(&self, local: Option<crate::features::Local>) {
        lock(&self.state).local = local;
    }

    /// Set the tablet-side features offered to apps (from the config, at
    /// startup; the controller's first evaluation applies it).
    pub fn set_offered(&self, offered: crate::features::Offered) {
        lock(&self.state).offered = offered;
    }

    /// Replace the tablet-side state (at startup, from the state file).
    pub fn set_app(&self, app: AppState) {
        let mut st = lock(&self.state);
        st.app = app;
        st.app_version += 1;
    }

    /// Change tablet-side settings only (no bus writes), under the state
    /// lock; unlike [`Handle::submit`] also in listen-only mode and before
    /// the session is Steady. Log lines are logged at info.
    pub fn update_app<F>(&self, f: F) -> Result<(), String>
    where
        F: FnOnce(&AppState) -> Result<(AppState, Vec<String>), String>,
    {
        let mut st = lock(&self.state);
        let (app, log) = f(&st.app)?;
        if app != st.app {
            st.app = app;
            st.app_version += 1;
        }
        for line in log {
            log_info!("{line}");
        }
        Ok(())
    }

    /// Sensor pairing status for the web app (times out stale steps).
    pub fn pairing_status(&self, now: Instant) -> serde_json::Value {
        let mut st = lock(&self.state);
        st.pairing.expire(now);
        crate::pairing::status(&st)
    }

    /// Start waiting for a sensor to pair with `zone`.
    pub fn pairing_start(&self, zone: u8, now: Instant) -> Result<(), String> {
        crate::pairing::start(&mut lock(&self.state), zone, now)
    }

    /// Attach the sensor that asked to pair to its zone (register 12 write).
    pub fn pairing_confirm(&self, now: Instant) -> Result<(), String> {
        lock(&self.state).pairing.expire(now);
        let mut next = None;
        self.submit(now, |st| {
            let (w, n) = crate::pairing::attach_write(st, now)?;
            log_info!(
                "sensor pairing: API write: {} (experimental, unverified on hardware)",
                crate::describe(&w)
            );
            next = Some(n);
            Ok(vec![w].into())
        })
        .map_err(|e| e.to_string())?;
        if let Some(n) = next {
            lock(&self.state).pairing = n;
        }
        Ok(())
    }

    /// Change a zone's damper limits (see [`crate::dampers`]).
    pub fn set_dampers(&self, zone: u8, min: u8, max: u8, now: Instant) -> Result<(), String> {
        self.submit(now, |st| crate::dampers::plan(st, zone, min, max, now))
            .map_err(|e| e.to_string())
    }

    /// Zone sensor diagnostics for `GET /ductbridge/diagnostics`.
    pub fn diagnostics(&self, now: Instant) -> serde_json::Value {
        let st = lock(&self.state);
        st.diagnostics
            .to_json(now, st.app.diagnostics.missing_after())
    }

    /// Stop any pairing in progress.
    pub fn pairing_cancel(&self) {
        lock(&self.state).pairing = crate::pairing::Pairing::Idle;
    }

    /// Compute a plan from the current state and apply it, all under one
    /// lock, so concurrent requests see each other's pending values and
    /// state changes. Nothing is applied unless `plan` succeeds and writes
    /// are allowed (active mode, session Steady), even a plan that only
    /// changes the tablet-side state.
    pub fn submit<F>(&self, now: Instant, plan: F) -> Result<(), SubmitError>
    where
        F: FnOnce(&BusState) -> Result<Plan, String>,
    {
        let mut st = lock(&self.state);
        let Plan {
            writes,
            app,
            log,
            warnings,
        } = plan(&st).map_err(SubmitError::Rejected)?;
        let err = |e| Err(SubmitError::Write(e));
        if st.mode == TxMode::ListenOnly {
            return err(WriteError::ListenOnly);
        }
        if st.phase != Some(Phase::Steady) {
            return err(WriteError::NotReady);
        }
        if writes.iter().any(|r| r.dest != DEST_CB) {
            return err(WriteError::NotToControlBox);
        }
        for record in writes {
            st.last_seq += 1;
            let seq = st.last_seq;
            self.tx
                .send(TaggedWrite { record, tag: seq })
                .map_err(|_| SubmitError::Write(WriteError::Disconnected))?;
            st.pending.insert(
                key_of(&record),
                Pending {
                    record,
                    seq,
                    accepted: now,
                    confirmed: false,
                },
            );
        }
        if let Some(app) = app {
            if app != st.app {
                st.app = app;
                st.app_version += 1;
            }
        }
        for line in log {
            log_info!("{line}");
        }
        for line in warnings {
            log_warn!("{line}");
        }
        Ok(())
    }
}

/// Rate limiter for repeated warnings.
#[derive(Default)]
struct Throttle(Option<Instant>);

impl Throttle {
    fn ready(&mut self, now: Instant) -> bool {
        if self
            .0
            .is_some_and(|t| now.saturating_duration_since(t) < WARN_INTERVAL)
        {
            return false;
        }
        self.0 = Some(now);
        true
    }
}

pub struct Bridge {
    mode: TxMode,
    decoder: Decoder,
    /// Decoder counters from before the last reset.
    carry: DecoderStats,
    session: Session,
    /// Writes taken from a replaced session, re-queued once the new one is Steady.
    carried_writes: Vec<TaggedWrite>,
    state: Arc<Mutex<BusState>>,
    commands: Receiver<TaggedWrite>,
    last_tx: Option<(String, Instant)>,
    started: Instant,
    silent_warned: bool,
    foreign_warn: Throttle,
    online: HashMap<Unit, bool>,
    last_summary: Instant,
}

fn is_tablet_frame(p: &str) -> bool {
    p.starts_with("setCAN")
        || p.starts_with("ackCAN")
        || p == "getSystemData"
        // Legacy XML channel commands.
        || p.starts_with("getZoneData")
        || p.starts_with("setSystemData")
        || p.starts_with("setZoneData")
        || p == "getClock"
}

impl Bridge {
    pub fn new(mode: TxMode, now: Instant) -> (Bridge, Handle) {
        let state = Arc::new(Mutex::new(BusState::new(mode)));
        let (tx, rx) = mpsc::channel();
        let handle = Handle {
            state: state.clone(),
            tx,
        };
        let b = Bridge {
            mode,
            decoder: Decoder::new(),
            carry: DecoderStats::default(),
            session: Session::new(),
            carried_writes: Vec::new(),
            state,
            commands: rx,
            last_tx: None,
            started: now,
            silent_warned: false,
            foreign_warn: Throttle::default(),
            online: HashMap::new(),
            last_summary: now,
        };
        if mode == TxMode::Active {
            b.state().phase = Some(b.session.phase());
        }
        (b, handle)
    }

    fn state(&self) -> MutexGuard<'_, BusState> {
        lock(&self.state)
    }

    /// Start a fresh session (after the serial port was reopened). The
    /// register mirror and unit liveness are kept.
    pub fn reset(&mut self, now: Instant) {
        let d = self.decoder.stats();
        self.carry.noise_bytes += d.noise_bytes;
        self.carry.truncated += d.truncated;
        self.carry.malformed += d.malformed;
        self.decoder = Decoder::new();
        // Keep unconfirmed client writes. Firmware acks (07) and flushes (06)
        // belong to the old session's startup; the new session makes its own.
        let pending: Vec<TaggedWrite> = self
            .session
            .take_pending_writes()
            .into_iter()
            .filter(|w| !matches!(w.record.register, 0x06 | 0x07))
            .collect();
        if !pending.is_empty() {
            log_info!(
                "{} unconfirmed write(s) kept; resending once the new session is ready",
                pending.len()
            );
        }
        self.carried_writes.extend(pending);
        self.session = Session::new();
        // A legacy box's reply may lack <mac>: keep the unit it had.
        let hint = {
            let st = self.state();
            st.unit
                .filter(|_| st.legacy)
                .map(|u| (u, st.legacy_mac.clone()))
        };
        if let Some((u, mac)) = hint {
            self.session.set_legacy_hint(u, mac);
        }
        self.last_tx = None;
        self.started = now;
        self.silent_warned = false;
        let mut st = self.state();
        st.stats.reconnects += 1;
        if self.mode == TxMode::Active {
            st.phase = Some(Phase::Negotiating);
        }
    }

    /// Feed bytes read from the link. Returns the encoded frame to transmit,
    /// if this read ended with a Ping we should answer.
    pub fn on_bytes(&mut self, bytes: &[u8], now: Instant) -> Option<Vec<u8>> {
        self.decoder.push(bytes);
        let mut frames = Vec::new();
        while let Some(f) = self.decoder.next_frame() {
            frames.push(f);
        }
        self.sync_decoder_stats();
        // Anything after the final frame (even a partial or malformed one)
        // means the slot is already in use.
        let trailing = self.decoder.has_trailing_input();
        let n = frames.len();
        let mut reply = None;
        for (i, f) in frames.into_iter().enumerate() {
            reply = self.on_frame(&f, i + 1 == n && !trailing, now);
        }
        let payload = reply?;
        log_debug!("tx {payload}");
        self.state().stats.tx_frames += 1;
        let bytes = encode(&payload);
        self.last_tx = Some((payload, now));
        Some(bytes)
    }

    fn sync_decoder_stats(&mut self) {
        let d = self.decoder.stats();
        let c = self.carry;
        let mut st = self.state();
        st.stats.noise_bytes = c.noise_bytes + d.noise_bytes;
        st.stats.truncated_frames = c.truncated + d.truncated;
        st.stats.malformed_frames = c.malformed + d.malformed;
    }

    /// Handle one frame; returns a payload only for a Ping we answer.
    fn on_frame(&mut self, f: &Frame, last: bool, now: Instant) -> Option<String> {
        log_debug!("rx{} {}", if f.crc_ok { "" } else { " BAD-CRC" }, f.payload);
        {
            let mut st = self.state();
            st.stats.rx_frames += 1;
            if !f.crc_ok {
                st.stats.bad_crc += 1;
            }
        }
        let p = f.payload.as_str();

        if p == "Ping" {
            if !f.crc_ok {
                return None;
            }
            {
                let mut st = self.state();
                st.stats.pings += 1;
                st.last_ping = Some(now);
            }
            if self.silent_warned {
                self.silent_warned = false;
                log_info!("bus Pings resumed");
            }
            if self.mode == TxMode::ListenOnly {
                return None;
            }
            if !last {
                self.state().stats.missed_slots += 1;
                log_debug!("Ping slot missed: other input followed it");
                return None;
            }
            // Writes wait in the channel until the session is ready, so a
            // reset cannot leak them into a new session's startup.
            if self.session.phase() == Phase::Steady {
                // Older carried writes first, so newer commands to the same
                // register replace them (latest value wins).
                for w in self.carried_writes.drain(..) {
                    self.session.queue_tagged(w.record, w.tag);
                }
                self.drain_commands();
            }
            let out = self.session.on_frame(f);
            self.process_events(now);
            return out;
        }

        if is_tablet_frame(p) {
            if self.mode == TxMode::Active {
                let echo = self.last_tx.as_ref().is_some_and(|(sent, t)| {
                    sent == p && now.saturating_duration_since(*t) < ECHO_WINDOW
                });
                if echo {
                    self.state().stats.echoes += 1;
                } else {
                    self.state().stats.foreign_tablet_frames += 1;
                    if self.foreign_warn.ready(now) {
                        log_warn!(
                            "another device is answering Pings ({p:?}); \
                             unplug the original tablet before running in active mode"
                        );
                    }
                }
            }
            return None;
        }

        match self.mode {
            TxMode::Active => {
                self.session.on_frame(f);
                self.process_events(now);
            }
            TxMode::ListenOnly => self.observe_passive(f, now),
        }
        None
    }

    /// Listen-only: learn registers from the box's replies to the real tablet.
    fn observe_passive(&mut self, f: &Frame, now: Instant) {
        if !f.crc_ok {
            return;
        }
        let Some(rest) = f.payload.strip_prefix("getCAN ") else {
            return;
        };
        let (status, body) = rest.split_once(' ').unwrap_or((rest, ""));
        if status != "1" {
            return;
        }
        let mut st = self.state();
        for r in parse_list(body) {
            if matches!(r.dest, 0x03 | 0x04) {
                st.observe(r, now);
            }
        }
    }

    fn drain_commands(&mut self) {
        let mut n = 0;
        while let Ok(w) = self.commands.try_recv() {
            log_info!("write queued: {}", crate::describe(&w.record));
            self.session.queue_tagged(w.record, w.tag);
            n += 1;
        }
        self.state().stats.writes_queued += n;
    }

    fn process_events(&mut self, now: Instant) {
        let events = self.session.drain_events();
        let mut st = lock(&self.state);
        for e in events {
            match e {
                Event::Register(r) => {
                    st.observe(r, now);
                }
                Event::PhaseChanged(p) => {
                    log_info!("session phase: {p:?}");
                    st.phase = Some(p);
                }
                Event::WriteDropped(v) => {
                    st.stats.writes_dropped += v.len() as u64;
                    for w in &v {
                        // Only if it is still the latest submission; a newer
                        // one (queued, in flight or in the channel) stays.
                        let key = key_of(&w.record);
                        if st.pending.get(&key).is_some_and(|p| p.seq == w.tag) {
                            st.pending.remove(&key);
                        }
                    }
                    let list: Vec<String> = v.iter().map(|w| w.record.to_string()).collect();
                    log_warn!(
                        "control box never confirmed write; dropped: {}",
                        list.join(" ")
                    );
                }
                Event::WriteConfirmed(v) => {
                    // Only mark it: the session emits this before the same
                    // reply's register reports, and those (or later ones)
                    // clear it in `observe` once they reflect the value. An
                    // earlier report may predate the write.
                    for w in &v {
                        if let Some(p) = st.pending.get_mut(&key_of(&w.record)) {
                            if p.seq == w.tag {
                                p.confirmed = true;
                            }
                        }
                    }
                }
                Event::BadChecksum(p) => log_debug!("ignored frame with bad checksum: {p}"),
                Event::LegacyXml(x) => {
                    log_info!("control box sent unexpected XML ({} bytes)", x.len());
                    log_debug!("legacy XML: {x}");
                }
                Event::LegacyTransport { why, mac } => {
                    log_warn!("using the legacy XML transport: {why}");
                    st.legacy = true;
                    // Keep the known <mac> if this session's switching reply
                    // had none; api::unit_id checks it against the unit.
                    if mac.is_some() {
                        st.legacy_mac = mac;
                    }
                }
                Event::LegacyUnit { from, to, mac } => {
                    log_info!(
                        "control box sent its <mac>: unit {:02x}:{:05x} now {:02x}:{:05x}",
                        from.0,
                        from.1,
                        to.0,
                        to.1
                    );
                    st.forget_unit(from);
                    if mac.is_some() {
                        st.legacy_mac = mac;
                    }
                }
                Event::AutoFanUnsupported => {
                    if !st.auto_fan_unsupported {
                        st.auto_fan_unsupported = true;
                        log_warn!(
                            "the control box refused auto fan: not used until restart; if the unit has none, set auto_fan = false in the config"
                        );
                    }
                }
                Event::LegacyNote { warn, msg } => {
                    if warn {
                        log_warn!("{msg}");
                    } else {
                        log_info!("{msg}");
                    }
                }
                Event::LegacyCommand { payload, verified } => {
                    if verified {
                        log_info!("legacy command: {payload}");
                    } else {
                        log_info!("legacy command: {payload} (unverified command)");
                    }
                }
            }
        }
    }

    /// Periodic housekeeping: bus-silence warnings and unit online/offline
    /// transitions. Call at least once a second.
    pub fn tick(&mut self, now: Instant) {
        let st = lock(&self.state);
        let since = st.last_ping.unwrap_or(self.started);
        if !self.silent_warned && now.saturating_duration_since(since) >= BUS_SILENT {
            self.silent_warned = true;
            if st.last_ping.is_none() {
                log_warn!(
                    "no Ping from the control box yet; check wiring (A/B may be swapped) and port"
                );
            } else {
                log_warn!("no Ping from the control box for {}s", BUS_SILENT.as_secs());
            }
        }
        for &unit in st.last_seen.keys() {
            let on = st.is_online(unit, now);
            if self.online.insert(unit, on) != Some(on) {
                let (t, id) = unit;
                if on {
                    log_info!("unit {t:02x}:{id:05x} online");
                } else {
                    log_warn!("unit {t:02x}:{id:05x} offline");
                }
            }
        }
        if now.saturating_duration_since(self.last_summary) >= SUMMARY_INTERVAL {
            self.last_summary = now;
            log_info!(
                "phase {:?}, unit {}, {} registers; {:?}",
                st.phase,
                st.unit
                    .map(|(t, u)| format!("{t:02x}:{u:05x}"))
                    .unwrap_or_else(|| "none".into()),
                st.registers.len(),
                st.stats
            );
        }
        drop(st);
        if self.mode == TxMode::ListenOnly {
            // Handle refuses writes in this mode; discard any that raced in.
            while self.commands.try_recv().is_ok() {}
        }
    }
}

/// Write a frame in chunks of at most [`MAX_CHUNK`] bytes.
pub fn write_chunked<W: Write>(w: &mut W, bytes: &[u8]) -> io::Result<()> {
    for c in bytes.chunks(MAX_CHUNK) {
        w.write_all(c)?;
    }
    w.flush()
}

/// Drive the bridge over a link until it reports end of input (`Ok`) or an
/// I/O error (`Err`). Read timeouts are expected and only trigger [`Bridge::tick`].
pub fn run<L: Read + Write>(link: &mut L, bridge: &mut Bridge) -> io::Result<()> {
    let mut buf = [0u8; 512];
    loop {
        match link.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                if let Some(out) = bridge.on_bytes(&buf[..n], Instant::now()) {
                    write_chunked(link, &out)?;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
        bridge.tick(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registers::{flush, ZoneState};
    use std::collections::VecDeque;

    /// Decode the single payload in a reply slot.
    fn slot(out: Option<Vec<u8>>) -> String {
        let mut d = Decoder::new();
        d.push(&out.expect("expected a reply"));
        d.next_frame().unwrap().payload
    }

    #[test]
    fn a_confirmed_filter_reset_stops_waiting_at_the_next_register_01() {
        let t = Instant::now();
        let mut st = BusState::new(TxMode::Active);
        let warn = Record::parse("0703abcde0120020101000001").unwrap();
        let write = crate::registers::filter_reset(&warn).unwrap();
        let key = key_of(&write);
        let pending = |confirmed| Pending {
            record: write,
            seq: 1,
            accepted: t,
            confirmed,
        };
        // Not confirmed yet: a report may predate the write, keep waiting.
        st.pending.insert(key, pending(false));
        assert!(st.observe(warn, t));
        assert!(st.pending.contains_key(&key));
        // Confirmed, but the first report still shows the warning: it may
        // predate the reset, so still waiting; the second: logged, done.
        st.pending.insert(key, pending(true));
        assert!(st.observe(warn, t));
        assert!(st.pending.contains_key(&key));
        assert!(st.observe(warn, t));
        assert!(!st.pending.contains_key(&key));
        // Confirmed and cleared.
        st.pending.insert(key, pending(true));
        assert!(st.observe(Record::parse("0703abcde0120020101000000").unwrap(), t));
        assert!(!st.pending.contains_key(&key));
    }

    #[test]
    fn a_confirmed_damper_write_waits_out_a_stale_report() {
        let t = Instant::now();
        let mut st = BusState::new(TxMode::Active);
        let old = Record::parse("0703abcde0402006400020000").unwrap();
        let write = crate::registers::damper_limits(&old, 10, 90).unwrap();
        let key = key_of(&write);
        let pending = |seq| Pending {
            record: write,
            seq,
            accepted: t,
            confirmed: true,
        };
        // The reply confirming the write still carries the old limits:
        // kept, not reported as "not taken".
        st.pending.insert(key, pending(1));
        assert!(st.observe(old, t));
        assert!(st.pending.contains_key(&key));
        // The new limits: cleared.
        assert!(st.observe(Record::parse("0703abcde04020a5a00020000").unwrap(), t));
        assert!(!st.pending.contains_key(&key));
        assert!(st.stale_reports.is_empty());
        // Two reports without them: not taken, given up.
        st.pending.insert(key, pending(2));
        assert!(st.observe(old, t));
        assert!(st.pending.contains_key(&key));
        assert!(st.observe(old, t));
        assert!(!st.pending.contains_key(&key));
        // A newer submission starts counting afresh.
        st.pending.insert(key, pending(3));
        st.stale_reports.insert(key, 2);
        assert!(st.observe(old, t));
        assert!(st.pending.contains_key(&key));
    }

    /// After a reconnect, a legacy reply without `<mac>` keeps the unit and
    /// the id reported to clients (they would otherwise change).
    #[test]
    fn legacy_reconnect_without_mac_keeps_unit_and_id() {
        use crate::api::{self, ApiInfo};
        use crate::legacy::tests::{zone, SYSTEM};
        let t = Instant::now();
        let (mut b, h) = Bridge::new(TxMode::Active, t);
        let discover = |b: &mut Bridge, sys: &str, t: Instant| {
            assert_eq!(slot(b.on_bytes(&encode("Ping"), t)), "getSystemData");
            b.on_bytes(&encode(sys), t);
            for n in 1..=8u8 {
                slot(b.on_bytes(&encode("Ping"), t));
                b.on_bytes(&encode(&zone(n, 1, "23.0", "25.5", 40)), t);
            }
        };
        discover(&mut b, SYSTEM, t);
        assert_eq!(h.snapshot().legacy_mac.as_deref(), Some("0000000abcde"));

        b.reset(t);
        let t2 = t + Duration::from_secs(60);
        let no_mac = SYSTEM.replace("<mac>0000000abcde</mac>", "");
        assert_ne!(no_mac, SYSTEM);
        discover(&mut b, &no_mac, t2);
        // Still reported 70 s after the first records: online, same unit.
        let t3 = t2 + Duration::from_secs(70);
        let st = h.snapshot();
        assert_eq!(st.unit, Some((0x07, 0xabcde)));
        assert_eq!(st.legacy_mac.as_deref(), Some("0000000abcde"));
        let d = api::system_data(&st, &ApiInfo::default(), t3).unwrap();
        assert_eq!(d["aircons"]["ac1"]["info"]["uid"], "0000000abcde");
        assert_eq!(d["system"]["mid"], "0000000abcde");
    }

    /// Cold start on a reply without `<mac>`: once a reply carries one, the
    /// unit and `mid`/`uid` follow it and the placeholder unit is forgotten.
    #[test]
    fn legacy_cold_start_without_mac_learns_it_later() {
        use crate::api::{self, ApiInfo};
        use crate::legacy::tests::{zone, SYSTEM};
        let t = Instant::now();
        let (mut b, h) = Bridge::new(TxMode::Active, t);
        let no_mac = SYSTEM.replace("<mac>0000000abcde</mac>", "");
        assert_eq!(slot(b.on_bytes(&encode("Ping"), t)), "getSystemData");
        b.on_bytes(&encode(&no_mac), t);
        assert_eq!(h.snapshot().unit, Some((0x07, 1)));
        // Zone replies carry <mac>; then the system again.
        for n in 1..=8u8 {
            slot(b.on_bytes(&encode("Ping"), t));
            b.on_bytes(&encode(&zone(n, 1, "23.0", "25.5", 40)), t);
        }
        assert_eq!(slot(b.on_bytes(&encode("Ping"), t)), "getSystemData");
        b.on_bytes(&encode(&no_mac), t);
        for n in 1..=8u8 {
            slot(b.on_bytes(&encode("Ping"), t));
            b.on_bytes(&encode(&zone(n, 1, "23.0", "25.5", 40)), t);
        }
        let st = h.snapshot();
        assert_eq!(st.unit, Some((0x07, 0xabcde)));
        assert_eq!(st.legacy_mac.as_deref(), Some("0000000abcde"));
        assert!(st.registers.keys().all(|k| k.1 == 0xabcde));
        assert!(!st.last_seen.contains_key(&(0x07, 1)));
        let d = api::system_data(&st, &ApiInfo::default(), t).unwrap();
        assert_eq!(d["aircons"]["ac1"]["info"]["uid"], "0000000abcde");
        assert_eq!(d["system"]["mid"], "0000000abcde");
        assert_eq!(d["aircons"]["ac1"]["zones"].as_object().unwrap().len(), 8);
    }

    #[test]
    fn legacy_box_end_to_end() {
        use crate::api::{self, ApiInfo};
        use crate::legacy::tests::{zone, SYSTEM};
        let t = Instant::now();
        let (mut b, h) = Bridge::new(TxMode::Active, t);
        assert_eq!(slot(b.on_bytes(&encode("Ping"), t)), "getSystemData");
        assert_eq!(b.on_bytes(&encode(SYSTEM), t), None);
        for n in 1..=8u8 {
            assert_eq!(
                slot(b.on_bytes(&encode("Ping"), t)),
                format!("getZoneData?zone={n}")
            );
            let setting = u8::from(n >= 6);
            b.on_bytes(&encode(&zone(n, setting, "23.0", "25.5", 40 + n)), t);
        }
        // Back to the system poll; never a setCAN.
        assert_eq!(slot(b.on_bytes(&encode("Ping"), t)), "getSystemData");

        let st = h.snapshot();
        assert_eq!(st.phase, Some(Phase::Steady));
        assert!(st.legacy);
        let d = api::system_data(&st, &ApiInfo::default(), t).unwrap();
        let ac = &d["aircons"]["ac1"];
        assert_eq!(st.legacy_mac.as_deref(), Some("0000000abcde"));
        assert_eq!(ac["info"]["uid"], "0000000abcde");
        assert_eq!(d["system"]["mid"], "0000000abcde");
        assert_eq!(ac["info"]["unitType"], 25);
        assert_eq!(ac["info"]["state"], "off");
        assert_eq!(ac["info"]["mode"], "cool");
        assert_eq!(ac["info"]["myZone"], 6);
        assert_eq!(ac["info"]["noOfZones"], 8);
        assert_eq!(ac["zones"].as_object().unwrap().len(), 8);
        assert_eq!(ac["zones"]["z06"]["state"], "open");
        assert_eq!(ac["zones"]["z01"]["state"], "close");
        assert_eq!(ac["zones"]["z01"]["measuredTemp"], 25.5);
        assert_eq!(ac["zones"]["z03"]["rssi"], 43);

        // An app turns the unit on at high fan and opens zone 2.
        let q =
            r#"json={"ac1":{"info":{"state":"on","fan":"high"},"zones":{"z02":{"state":"open"}}}}"#;
        h.submit(t, |st| api::set_aircon(q, st, t)).unwrap();
        let sent: Vec<String> = (0..3)
            .map(|_| {
                let s = slot(b.on_bytes(&encode("Ping"), t));
                // Each command is answered (the box echoes the request).
                let req = s.split('?').next().unwrap().to_string();
                b.on_bytes(&encode(&format!("<request>{req}</request>")), t);
                s
            })
            .collect();
        assert_eq!(
            sent,
            [
                "setSystemData?airconOnOff=1",
                "setSystemData?fanSpeed=3",
                "setZoneData?zone=2&zoneSetting=1",
            ]
        );
        assert!(slot(b.on_bytes(&encode("Ping"), t)).starts_with("get"));

        // MyFan: switched on and selected; the box gets a real speed, never 5.
        let q = r#"json={"ac1":{"info":{"aaAutoFanModeEnabled":true,"fan":"autoAA"}}}"#;
        h.submit(t, |st| api::set_aircon(q, st, t)).unwrap();
        // (Bare replies above did not report the new state, so earlier
        // fields may be resent first; answer those.)
        let mut fan_cmds = Vec::new();
        for _ in 0..6 {
            let sent = slot(b.on_bytes(&encode("Ping"), t));
            if sent.starts_with("get") {
                break;
            }
            if sent.contains("fanSpeed") {
                fan_cmds.push(sent.clone());
            }
            b.on_bytes(&encode("<request>setSystemData</request>"), t);
        }
        assert!(
            !fan_cmds.is_empty() && fan_cmds.iter().all(|c| !c.ends_with("=5")),
            "{fan_cmds:?}"
        );
        let d = api::system_data(&h.snapshot(), &ApiInfo::default(), t).unwrap();
        assert_eq!(d["aircons"]["ac1"]["info"]["fan"], "autoAA");
        assert_eq!(d["aircons"]["ac1"]["info"]["aaAutoFanModeEnabled"], true);
    }

    /// In-memory link: replays scripted reads, records writes, and can echo
    /// writes back like a half-duplex RS-485 adapter.
    #[derive(Default)]
    struct MockLink {
        input: VecDeque<Vec<u8>>,
        /// Every individual `write` call.
        writes: Vec<Vec<u8>>,
        /// Index of the input chunk each complete frame was sent after.
        sent_after: Vec<usize>,
        reads: usize,
        echo: bool,
        pending: Vec<u8>,
    }

    impl MockLink {
        fn new(chunks: &[&str]) -> Self {
            MockLink {
                input: chunks.iter().map(|c| c.as_bytes().to_vec()).collect(),
                ..Default::default()
            }
        }
        /// The decoded payloads we transmitted.
        fn sent(&self) -> Vec<String> {
            let mut d = Decoder::new();
            d.push(&self.writes.concat());
            std::iter::from_fn(|| d.next_frame())
                .map(|f| {
                    assert!(f.crc_ok);
                    f.payload
                })
                .collect()
        }
    }

    impl Read for MockLink {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let Some(c) = self.input.pop_front() else {
                return Ok(0);
            };
            self.reads += 1;
            buf[..c.len()].copy_from_slice(&c);
            Ok(c.len())
        }
    }

    impl Write for MockLink {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.writes.push(b.to_vec());
            self.pending.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            let frame = std::mem::take(&mut self.pending);
            self.sent_after.push(self.reads);
            if self.echo {
                self.input.push_front(frame);
            }
            Ok(())
        }
    }

    fn fr(p: &str) -> String {
        String::from_utf8(encode(p)).unwrap()
    }

    /// The control box's side of a normal startup for unit abcde.
    fn startup_script() -> Vec<String> {
        vec![
            fr("Ping"),
            fr("CAN2 in use"),
            fr("Ping"),
            fr("getCAN 1 0703abcde0602030100000000"),
            fr("Ping"),
            fr("Ping"),
            fr("getCAN 1 0703abcde0501010330000100 0703abcde0301e40030000000"),
            fr("Ping"),
            fr("Ping"),
        ]
    }

    const STARTUP_REPLIES: [&str; 6] = [
        "getSystemData",
        "setCAN 0701000000600000000000000",
        "ackCAN 1",
        "setCAN 0701abcde0700000000000000 0701abcde0600000000000000",
        "ackCAN 1",
        "setCAN ",
    ];

    fn run_script(mode: TxMode, script: &[String], echo: bool) -> (MockLink, Bridge, Handle) {
        let (mut b, h) = Bridge::new(mode, Instant::now());
        let chunks: Vec<&str> = script.iter().map(String::as_str).collect();
        let mut link = MockLink::new(&chunks);
        link.echo = echo;
        run(&mut link, &mut b).unwrap();
        (link, b, h)
    }

    #[test]
    fn active_startup_over_mock_link() {
        let (link, _b, h) = run_script(TxMode::Active, &startup_script(), false);
        assert_eq!(link.sent(), STARTUP_REPLIES);
        // Every reply was sent straight after a Ping (chunks 1,3,5,6,8,9).
        assert_eq!(link.sent_after, [1, 3, 5, 6, 8, 9]);
        let st = h.snapshot();
        assert_eq!(st.phase, Some(Phase::Steady));
        assert_eq!(st.unit, Some((0x07, 0xabcde)));
        assert_eq!(st.registers.len(), 3);
        assert!(st.is_online((0x07, 0xabcde), Instant::now()));
        assert_eq!(st.stats.pings, 6);
        assert_eq!(st.stats.tx_frames, 6);
        assert_eq!(st.stats.foreign_tablet_frames, 0);
    }

    #[test]
    fn half_duplex_echo_is_ignored() {
        let (link, _b, h) = run_script(TxMode::Active, &startup_script(), true);
        assert_eq!(link.sent(), STARTUP_REPLIES);
        let st = h.snapshot();
        assert_eq!(st.stats.echoes, 6);
        assert_eq!(st.stats.foreign_tablet_frames, 0);
        assert_eq!(st.phase, Some(Phase::Steady));
    }

    #[test]
    fn listen_only_never_transmits_but_learns_registers() {
        // The real tablet's traffic is on the bus too.
        let mut script = vec![];
        for (cb, tablet) in startup_script().iter().zip(STARTUP_REPLIES.iter().cycle()) {
            script.push(cb.clone());
            script.push(fr(tablet));
        }
        let (link, _b, h) = run_script(TxMode::ListenOnly, &script, false);
        assert!(link.writes.is_empty());
        let st = h.snapshot();
        assert_eq!(st.phase, None);
        assert_eq!(st.unit, Some((0x07, 0xabcde)));
        assert_eq!(st.registers.len(), 3);
        assert_eq!(st.stats.foreign_tablet_frames, 0);
        assert_eq!(
            h.queue_write(flush(0x07, 0xabcde)),
            Err(WriteError::ListenOnly)
        );
    }

    #[test]
    fn writes_go_out_in_63_byte_chunks() {
        let mut script = startup_script();
        script.push(fr("getCAN 1 "));
        let (mut b, h) = Bridge::new(TxMode::Active, Instant::now());
        let chunks: Vec<&str> = script.iter().map(String::as_str).collect();
        let mut link = MockLink::new(&chunks);
        run(&mut link, &mut b).unwrap();
        for zone in 1..=10 {
            let z = ZoneState {
                zone,
                open: true,
                percent: 50,
                sensor_type: 0,
                set_temp: 22.0,
                measured_temp: None,
            };
            h.queue_write(z.encode_write(0x07, 0xabcde).unwrap())
                .unwrap();
        }
        link.input.push_back(encode("Ping"));
        link.input.push_back(encode("Ping"));
        link.writes.clear();
        run(&mut link, &mut b).unwrap();
        assert!(link.writes.iter().all(|w| w.len() <= MAX_CHUNK));
        let sent = link.sent();
        assert_eq!(sent[0], "ackCAN 1");
        assert!(sent[1].starts_with("setCAN 0701abcde0301b2"));
        assert_eq!(sent[1].split(' ').count(), 11);
        assert!(link.writes.len() > 5);
        assert_eq!(h.snapshot().stats.writes_queued, 10);
    }

    #[test]
    fn writes_refused_until_steady_and_must_target_cb() {
        let (_b, h) = Bridge::new(TxMode::Active, Instant::now());
        assert_eq!(h.queue_write(flush(7, 1)), Err(WriteError::NotReady));
        let (_l, _b, h) = run_script(TxMode::Active, &startup_script(), false);
        let mut r = flush(7, 0xabcde);
        r.dest = 0x03;
        assert_eq!(h.queue_write(r), Err(WriteError::NotToControlBox));
        assert_eq!(h.queue_write(flush(7, 0xabcde)), Ok(()));
    }

    #[test]
    fn answers_only_the_last_ping_in_a_read() {
        let (mut b, h) = Bridge::new(TxMode::Active, Instant::now());
        let t = Instant::now();
        let two = [encode("Ping"), encode("Ping")].concat();
        let out = b.on_bytes(&two, t).unwrap();
        assert_eq!(out, encode("getSystemData"));
        // Ping followed by someone else's reply: the slot is gone.
        let taken = [encode("Ping"), encode("setCAN ")].concat();
        assert_eq!(b.on_bytes(&taken, t), None);
        let st = h.snapshot().stats;
        assert_eq!(st.missed_slots, 2);
        assert_eq!(st.foreign_tablet_frames, 1);
    }

    #[test]
    fn partial_or_malformed_input_after_ping_suppresses_reply() {
        let t = Instant::now();
        for tail in [&b"<U>setCAN "[..], b"<U>setCAN </U=zz>"] {
            let (mut b, h) = Bridge::new(TxMode::Active, t);
            let bytes = [encode("Ping"), tail.to_vec()].concat();
            assert_eq!(b.on_bytes(&bytes, t), None);
            assert_eq!(h.snapshot().stats.missed_slots, 1);
            // The session did not advance: the next clean Ping negotiates.
            b.on_bytes(b"</U=b2>", t);
            assert_eq!(
                b.on_bytes(&encode("Ping"), t),
                Some(encode("getSystemData"))
            );
        }
        // Trailing whitespace or line noise (no frame start) is fine.
        for tail in [&b" \r\n"[..], b"\x00", b"\xff\x00 "] {
            let (mut b, _h) = Bridge::new(TxMode::Active, t);
            let bytes = [encode("Ping"), tail.to_vec()].concat();
            assert_eq!(b.on_bytes(&bytes, t), Some(encode("getSystemData")));
        }
    }

    #[test]
    fn unknown_mode_is_applied_as_auto() {
        let (mut b, h) = Bridge::new(TxMode::ListenOnly, Instant::now());
        b.on_bytes(
            &encode("getCAN 1 0703abcde0501060330000100"),
            Instant::now(),
        );
        let st = h.snapshot();
        assert_eq!(st.stats.invalid_records, 0);
        assert_eq!(st.registers.len(), 1);
    }

    #[test]
    fn writes_buffered_across_reset_wait_for_steady() {
        let (_l, mut b, h) = run_script(TxMode::Active, &startup_script(), false);
        h.queue_write(flush(0x07, 0x12345)).unwrap();
        b.reset(Instant::now());
        let script = startup_script();
        let chunks: Vec<&str> = script.iter().map(String::as_str).collect();
        let mut link = MockLink::new(&chunks);
        run(&mut link, &mut b).unwrap();
        let sent = link.sent();
        // Startup is unchanged; the write goes out only once Steady.
        assert_eq!(sent[..5], STARTUP_REPLIES[..5]);
        assert_eq!(sent[5], "setCAN 0701123450600000000000000");
    }

    #[test]
    fn unconfirmed_writes_survive_a_reset() {
        let zone = |zone, pct| {
            ZoneState {
                zone,
                open: true,
                percent: pct,
                sensor_type: 0,
                set_temp: 22.0,
                measured_temp: None,
            }
            .encode_write(0x07, 0xabcde)
            .unwrap()
        };
        let t = Instant::now();
        // Sent but never confirmed.
        let (_l, mut b, h) = run_script(TxMode::Active, &startup_script(), false);
        h.queue_write(zone(1, 30)).unwrap();
        let sent = b.on_bytes(&encode("Ping"), t).unwrap();
        assert_eq!(sent, encode(&format!("setCAN {}", zone(1, 30))));
        // Drained but waiting behind an ackCAN.
        b.on_bytes(&encode("getCAN 0"), t);
        h.queue_write(zone(1, 40)).unwrap();
        h.queue_write(zone(2, 50)).unwrap();
        assert_eq!(b.on_bytes(&encode("Ping"), t), Some(encode("ackCAN 1")));

        b.reset(t);
        let script = startup_script();
        let chunks: Vec<&str> = script.iter().map(String::as_str).collect();
        let mut link = MockLink::new(&chunks);
        run(&mut link, &mut b).unwrap();
        let sent = link.sent();
        assert_eq!(sent[..5], STARTUP_REPLIES[..5]);
        // Zone 1 merged to its latest value; zone 2 kept.
        assert_eq!(sent[5], format!("setCAN {} {}", zone(1, 40), zone(2, 50)));
    }

    const ON: &str = "0701abcde0501010330000100";
    const OFF: &str = "0701abcde0500010330000100";
    const KEY: RegKey = (0x07, 0xabcde, 0x05, 0);

    fn rec(s: &str) -> Record {
        Record::parse(s).unwrap()
    }
    /// The box's report of register 05 with the given payload.
    fn report(payload: &str) -> Vec<u8> {
        encode(&format!("getCAN 1 0703abcde05{payload}"))
    }

    #[test]
    fn pending_clears_only_after_confirmation_and_reflection() {
        let (_l, mut b, h) = run_script(TxMode::Active, &startup_script(), false);
        let t = Instant::now();
        h.queue_write(rec(OFF)).unwrap();
        let st = h.snapshot();
        assert_eq!(st.desired(&KEY, t), Some(&rec(OFF)));
        // Confirmed register is unchanged until the box reflects the write.
        assert_eq!(st.registers[&KEY].payload[0], 1);
        assert_eq!(
            st.desired(&KEY, t + PENDING_TTL + Duration::from_secs(1)),
            st.registers.get(&KEY)
        );
        // A reflecting report before the write is even sent does not clear it.
        b.on_bytes(&report("00010330000100"), t);
        assert!(!h.snapshot().pending[&KEY].confirmed);
        assert_eq!(b.on_bytes(&encode("Ping"), t), Some(encode("ackCAN 1")));
        assert_eq!(
            b.on_bytes(&encode("Ping"), t),
            Some(encode(&format!("setCAN {OFF}")))
        );
        // Confirmed with the new value in the same reply: cleared.
        b.on_bytes(&report("00010330000100"), t);
        assert!(h.snapshot().pending.is_empty());
    }

    #[test]
    fn stale_report_does_not_clear_a_newer_queued_write() {
        // on/cool; send off, then queue on again before off is confirmed.
        let (_l, mut b, h) = run_script(TxMode::Active, &startup_script(), false);
        let t = Instant::now();
        h.queue_write(rec(OFF)).unwrap();
        assert_eq!(
            b.on_bytes(&encode("Ping"), t),
            Some(encode(&format!("setCAN {OFF}")))
        );
        h.queue_write(rec(ON)).unwrap();
        // An unconfirming "on" report (nack + stale register) arrives.
        b.on_bytes(&encode("getCAN 0"), t);
        assert_eq!(b.on_bytes(&encode("Ping"), t), Some(encode("ackCAN 1")));
        b.on_bytes(&report("01010330000100"), t);
        let st = h.snapshot();
        assert_eq!(st.desired(&KEY, t), Some(&rec(ON)), "queued on kept");
        assert!(!st.pending[&KEY].confirmed);
    }

    #[test]
    fn drop_keeps_pending_while_a_replacement_is_queued() {
        let (_l, mut b, h) = run_script(TxMode::Active, &startup_script(), false);
        let t = Instant::now();
        h.queue_write(rec(OFF)).unwrap();
        let first = b.on_bytes(&encode("Ping"), t).unwrap();
        for _ in 0..crate::session::MAX_RETRIES {
            assert_eq!(b.on_bytes(&encode("Ping"), t), Some(first.clone()));
        }
        // Resubmitted (identical) before the old one is dropped.
        h.queue_write(rec(OFF)).unwrap();
        // This Ping drops the old write and sends the replacement.
        assert_eq!(b.on_bytes(&encode("Ping"), t), Some(first));
        let st = h.snapshot();
        assert_eq!(st.stats.writes_dropped, 1);
        assert_eq!(
            st.desired(&KEY, t),
            Some(&rec(OFF)),
            "replacement still pending"
        );
        // With nothing queued, a drop does clear it.
        for _ in 0..=crate::session::MAX_RETRIES {
            b.on_bytes(&encode("Ping"), t);
        }
        assert!(h.snapshot().pending.is_empty());
    }

    #[test]
    fn confirmation_waits_for_a_reflecting_report_in_or_after_its_reply() {
        // Send off, queue on; off is confirmed with a stale "on" report, then
        // on is confirmed with an (older) "off" report.
        let (_l, mut b, h) = run_script(TxMode::Active, &startup_script(), false);
        let t = Instant::now();
        h.queue_write(rec(OFF)).unwrap();
        assert_eq!(
            b.on_bytes(&encode("Ping"), t),
            Some(encode(&format!("setCAN {OFF}")))
        );
        h.queue_write(rec(ON)).unwrap();
        b.on_bytes(&report("01010330000100"), t); // confirms off, reports on
        assert_eq!(b.on_bytes(&encode("Ping"), t), Some(encode("ackCAN 1")));
        assert_eq!(
            b.on_bytes(&encode("Ping"), t),
            Some(encode(&format!("setCAN {ON}")))
        );
        b.on_bytes(&report("00010330000100"), t); // confirms on, reports off
        let st = h.snapshot();
        assert_eq!(st.desired(&KEY, t), Some(&rec(ON)), "accepted on kept");
        assert!(st.pending[&KEY].confirmed);
        // A later report showing on clears it.
        assert_eq!(b.on_bytes(&encode("Ping"), t), Some(encode("ackCAN 1")));
        b.on_bytes(&report("01010330000100"), t);
        assert!(h.snapshot().pending.is_empty());
    }

    #[test]
    fn drop_keeps_pending_for_a_write_still_in_the_channel() {
        let (_l, mut b, h) = run_script(TxMode::Active, &startup_script(), false);
        let t = Instant::now();
        h.queue_write(rec(OFF)).unwrap();
        let first = b.on_bytes(&encode("Ping"), t).unwrap();
        for _ in 0..crate::session::MAX_RETRIES {
            assert_eq!(b.on_bytes(&encode("Ping"), t), Some(first.clone()));
        }
        // The dropping Ping, with a resubmission landing after the drain but
        // before events are processed (as from another thread).
        let ping = Frame {
            payload: "Ping".into(),
            crc_ok: true,
        };
        b.session.on_frame(&ping);
        h.queue_write(rec(OFF)).unwrap();
        b.process_events(t);
        let st = h.snapshot();
        assert_eq!(st.stats.writes_dropped, 1);
        assert_eq!(st.desired(&KEY, t), Some(&rec(OFF)), "channel write kept");
        // It is drained and sent on the next Ping, still the pending value.
        assert_eq!(b.on_bytes(&encode("Ping"), t), Some(first));
        assert_eq!(h.snapshot().pending[&KEY].seq, 2);
    }

    #[test]
    fn identical_value_confirmation_for_an_older_submission_does_not_mark_newer() {
        // off sent (seq 1); identical off resubmitted (seq 2) and queued.
        // Confirming seq 1 must not mark seq 2 confirmed, so a reflecting
        // report then leaves seq 2 pending until its own confirmation.
        let (_l, mut b, h) = run_script(TxMode::Active, &startup_script(), false);
        let t = Instant::now();
        h.queue_write(rec(OFF)).unwrap();
        assert_eq!(
            b.on_bytes(&encode("Ping"), t),
            Some(encode(&format!("setCAN {OFF}")))
        );
        h.queue_write(rec(OFF)).unwrap();
        b.on_bytes(&report("00010330000100"), t); // confirms seq 1, reflects
        let st = h.snapshot();
        assert_eq!(st.pending[&KEY].seq, 2);
        assert!(!st.pending[&KEY].confirmed);
        // seq 2 goes out, is confirmed and reflected: cleared.
        assert_eq!(b.on_bytes(&encode("Ping"), t), Some(encode("ackCAN 1")));
        assert_eq!(
            b.on_bytes(&encode("Ping"), t),
            Some(encode(&format!("setCAN {OFF}")))
        );
        b.on_bytes(&report("00010330000100"), t);
        assert!(h.snapshot().pending.is_empty());
    }

    #[test]
    fn carried_writes_keep_their_sequence_numbers() {
        let (_l, mut b, h) = run_script(TxMode::Active, &startup_script(), false);
        let t = Instant::now();
        h.queue_write(rec(OFF)).unwrap();
        b.on_bytes(&encode("Ping"), t); // in flight, unconfirmed
        b.reset(t);
        let script = startup_script();
        let chunks: Vec<&str> = script.iter().map(String::as_str).collect();
        let mut link = MockLink::new(&chunks);
        run(&mut link, &mut b).unwrap();
        assert_eq!(link.sent()[5], format!("setCAN {OFF}"));
        // Confirmed with a reflecting report after the reset: cleared,
        // because the carried write kept seq 1.
        b.on_bytes(&report("00010330000100"), t);
        assert!(h.snapshot().pending.is_empty());
    }

    #[test]
    fn api_unit_is_the_one_reporting_status() {
        let (mut b, h) = Bridge::new(TxMode::ListenOnly, Instant::now());
        let t = Instant::now();
        b.on_bytes(&encode("getCAN 1 0803fffff0602030500000000"), t);
        assert_eq!(h.snapshot().unit, Some((0x08, 0xfffff)));
        b.on_bytes(&encode("getCAN 1 0803abcde0501010330000100"), t);
        assert_eq!(h.snapshot().unit, Some((0x08, 0xabcde)));
        b.on_bytes(&encode("getCAN 1 0803fffff0501010330000100"), t);
        assert_eq!(h.snapshot().unit, Some((0x08, 0xabcde)));
    }

    #[test]
    fn submit_is_all_or_nothing() {
        let (_l, mut b, h) = run_script(TxMode::Active, &startup_script(), false);
        let t = Instant::now();
        let e = h.submit(t, |_| Err("nope".into())).unwrap_err();
        assert_eq!(e, SubmitError::Rejected("nope".into()));
        let mut bad = flush(7, 1);
        bad.dest = 3;
        let e = h
            .submit(t, |_| Ok(vec![flush(7, 2), bad].into()))
            .unwrap_err();
        assert_eq!(e, SubmitError::Write(WriteError::NotToControlBox));
        assert!(h.snapshot().pending.is_empty());
        assert_eq!(b.on_bytes(&encode("Ping"), t), Some(encode("setCAN ")));
    }

    #[test]
    fn bad_checksum_ping_is_not_answered() {
        let (mut b, h) = Bridge::new(TxMode::Active, Instant::now());
        assert_eq!(b.on_bytes(b"<U>Ping</U=00>", Instant::now()), None);
        assert_eq!(h.snapshot().stats.bad_crc, 1);
    }

    #[test]
    fn invalid_records_are_flagged_not_applied() {
        let (mut b, h) = Bridge::new(TxMode::ListenOnly, Instant::now());
        // Zone 11 and mode 2-but-on=2 are out of range; zone 1 is fine.
        let f = encode("getCAN 1 0703abcde030be40030000000 0703abcde0502010330000100 0703abcde0301e40030000000");
        b.on_bytes(&f, Instant::now());
        let st = h.snapshot();
        assert_eq!(st.stats.invalid_records, 2);
        assert_eq!(st.registers.len(), 1);
    }

    #[test]
    fn units_go_offline_after_80s_wired_260s_rf() {
        let t0 = Instant::now();
        let (mut b, h) = Bridge::new(TxMode::ListenOnly, t0);
        b.on_bytes(
            &encode("getCAN 1 0703abcde0501010330000100 0803fffff0501010330000100"),
            t0,
        );
        let st = h.snapshot();
        let wired = (0x07, 0xabcde);
        let rf = (0x08, 0xfffff);
        let at = |s| t0 + Duration::from_secs(s);
        assert!(st.is_online(wired, at(79)) && !st.is_online(wired, at(80)));
        assert!(st.is_online(rf, at(259)) && !st.is_online(rf, at(260)));
        assert!(!st.is_online((0x07, 1), t0));
        b.tick(at(100));
        assert_eq!(b.online.get(&wired), Some(&false));
        assert_eq!(b.online.get(&rf), Some(&true));
    }

    #[test]
    fn counts_noise_and_survives_garbage() {
        let (mut b, h) = Bridge::new(TxMode::Active, Instant::now());
        let out = b.on_bytes(
            b"\x00\xffjunk<U>getCAN 1 0703<U>Ping</U=db>",
            Instant::now(),
        );
        assert_eq!(out, Some(encode("getSystemData")));
        let st = h.snapshot().stats;
        assert_eq!(st.noise_bytes, 6);
        assert_eq!(st.truncated_frames, 1);
    }

    #[test]
    fn reset_restarts_session_but_keeps_mirror() {
        let (_l, mut b, h) = run_script(TxMode::Active, &startup_script(), false);
        b.reset(Instant::now());
        let st = h.snapshot();
        assert_eq!(st.phase, Some(Phase::Negotiating));
        assert_eq!(st.registers.len(), 3);
        assert_eq!(st.stats.reconnects, 1);
        assert_eq!(
            b.on_bytes(&encode("Ping"), Instant::now()),
            Some(encode("getSystemData"))
        );
    }
}
