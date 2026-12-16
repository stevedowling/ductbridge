# CLAUDE.md

Guidance for Claude Code working in this repository.

## Project

ductbridge replaces the Android wall tablet of an Advantage Air ducted
air-conditioning zone controller. It runs on a Raspberry Pi with a USB-RS485
adapter, talks directly to the control box (CB) over RS-485, and will serve
the same local HTTP API (port 2025) the tablet serves, so existing phone apps
and Home Assistant's `advantage_air` integration keep working unchanged.

Target deployment: Raspberry Pi 3 Model B/B+, 64-bit Raspberry Pi OS Lite,
**wired Ethernet only (no Wi-Fi dependency)**, USB-RS485 dongle (FTDI or
CH340) at `/dev/ttyUSB0`, run as a systemd service. Binaries are built by CI
(cross-compiled), not on the Pi.

## Repository rules

- **Public repo.** No personal details (names, addresses, emails, IPs, unit
  IDs from a real system, photos). Use placeholder unit id `abcde` in tests.
- **No vendor material.** Never add Advantage Air code, binaries, APKs,
  decompiled sources, or tables copied from them. Cite the public aa_interop
  spec or "observed behaviour of the original tablet" instead.
- Keep Advantage Air product names out of crate/binary names; describing
  compatibility in docs is fine. Keep the "not affiliated" notice in README.
- Every change: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test` must pass. Add tests with each fix or feature.
- Keep protocol logic pure (no I/O) so it is testable; I/O lives in thin
  adapters and binaries.
- Capabilities come from what the control box reports, not from any one
  installation (systems differ: older XML boxes, newer register boxes). Never
  hard-code one system's values; where a box cannot report a capability,
  offer it, detect a refusal and stop offering it, or make it configurable.

## Layout

```
src/crc.rs        CRC-8 for frames
src/frame.rs      <U>payload</U=xx> encoder + streaming decoder
src/record.rs     25-hex-char CAN2 register records
src/registers.rs  typed registers 01, 03, 04, 05, 06, 07, 08, 0a + write builders
src/session.rs    tablet-side session state machine (pure)
src/bridge.rs     Bridge (session + decoder + shared BusState, pure on_bytes/tick),
                  Handle for the API layer, run() I/O loop, MockLink tests
src/api.rs        port-2025 JSON API: getSystemData builder, setAircon → writes (pure)
src/http.rs       std-only HTTP/1.1 server for the API (parse_request/route pure)
src/state.rs      persisted tablet-side state (names, timers, features), atomic save
src/features.rs   timers, climate control, MyAuto, quiet night (pure: snapshot+time → Plan)
src/sim.rs        simulated control box (pure SimBox + SimLink) for --simulate
src/probe.rs      read-only probe of a legacy XML box (--probe FILE; pure + scrub)
src/pairing.rs    wireless sensor pairing via register 12 (web app, register boxes; pure)
src/dampers.rs    damper limits (min/max per zone) via /ductbridge/setDampers (pure)
src/diagnostics.rs zone sensor diagnostics: changes, flag history, "may be missing" (pure)
src/scenes.rs     scenes (myScenes): add/edit/delete via /setScene, kept in the state file
src/monitors.rs   events (myMonitors): /setMonitor, zone-temperature trigger → aircon settings
src/settings.rs   ductbridge's own settings (MySleep$aver, MyFan, diagnostics) (pure)
src/web.rs        web app at /ductbridge/ (embedded src/web/index.html) and its login
src/guard.rs      refuses cross-site browser requests and rebinding Host names (pure)
src/legacy.rs     legacy XML transport: XML replies → register records, register
                  writes → setSystemData/setZoneData commands, poll/command channel
src/config.rs     defaults < config file < CLI (pure; file reader injected)
src/log.rs        levelled stderr logging; journald priorities under systemd
src/lib.rs        module wiring + describe() for logs
src/bin/ductbridge.rs           bus daemon (opens port, reconnects, runs bridge)
src/bin/ductbridge-monitor.rs   listen-only bus monitor (never transmits)
packaging/        systemd unit, example config, INSTALL.md, pitest.py (on-Pi checks)
app/              Flutter companion app (Android, iOS, Linux); see app/README.md
.github/workflows/ci.yml        fmt, clippy, test, aarch64 cross-build (PRs; on main only to release);
                                a Markdown-only push to a PR skips it if the last commit passed
.github/workflows/app.yml       app: format, analyze, test; Linux (+.deb, AppImage), APK (Gradle cache), iOS builds (app PRs)
.github/workflows/release.yml   merge to main: if v<Cargo version> is new, ci.yml, tag + release; else nothing
.github/workflows/app-release.yml  merge to main touching app/: if app-v<pubspec> is new, app.yml (no iOS), release (APK, .deb, AppImage, tarball)
```

## Protocol facts (confirmed)

Physical (aa_interop spec; verify pins with a multimeter on each system):

| RJ45 pin | Signal |
|---|---|
| 1 | RS-485 B (+) |
| 2 | RS-485 A (−) |
| 4, 6 | GND |
| 5 | ~14 V DC to tablet — never connect to the adapter |

- RS-485 half-duplex, **57600 baud, 8N1**. Confirmed two ways: spec, and the
  original tablet's USB-serial bridge configuration.
- Frame: `<U>payload</U=xx>`; `xx` = CRC-8 of payload, two lowercase hex.
- CRC-8: reflected, poly 0xB2, init 0x00, final XOR 0xFF. Golden values:
  `Ping`→`db`, `setCAN `→`b2`, `ackCAN 1`→`aa`, `getSystemData`→`15`,
  `getCAN 1 `→`00`, `setCAN 0201000000236000000000000 `→`ce` (the last two
  from a real 2024 bus capture).
- Original tablet writes frames in chunks of at most 63 bytes.
- Record: `TT DD UUUUU RR PPPPPPPPPPPPPP` (25 hex chars). TT unit type
  (02 lights, 07 aircon wired, 08 aircon RF/split). DD destination (01 = to
  CB; 03 or 04 = to tablet). UUUUU 20-bit unit id. RR register. 7 payload bytes.
  Records not exactly 25 chars are ignored (as the original tablet does).
- Split-system CBs use unit type 08; always echo the CB's unit type in writes.

Bus conversation:

- CB sends `Ping` repeatedly; the interval varies by box (about every
  100 ms on the real legacy box, about once a second in the spec). The
  tablet may send **one** frame in the slot after each Ping, and must never
  transmit otherwise.
- Startup: reply `getSystemData` to each Ping until the CB answers anything
  (modern CBs answer `CAN2 in use`; older ones may send XML `<request>…`).
- Dump: `setCAN 0701000000600000000000000` (global flush). CB announces with
  register 06 (firmware). Reply to **every** register-06 announcement with
  register 07, all-zero payload, same unit type and id (mandatory). Then send
  a unit-scoped flush (register 06 with the unit's id).
- Steady state reply priority per Ping: `ackCAN` > resend unconfirmed write >
  queued writes > empty poll `setCAN `.
- After any `getCAN`, the next slot is `ackCAN 1` (CRC good) or `ackCAN 0`
  (CRC bad; do not apply its records).
- `getCAN 1 …` = accepted + register updates; `getCAN 0` = nack, resend.
  A write stays in flight until `getCAN 1`; resend on later Pings (bounded).
- Max **25 records per `setCAN`** (original tablet's limit). Records joined
  by single spaces, no trailing space; empty poll is exactly `setCAN `.
- Do not send the empty poll while `CAN2 in use` is outstanding.
- Original tablet marks a unit offline if its registers are not seen for 80 s
  (260 s for RF/split units).

Registers in use (aa_interop `04-registers.md`; the spec's *tables* are
reliable, a few of its *worked examples* contradict them, e.g. an error code
labelled "AA14" whose bytes decode to "AA4"):

- 05 system status: on(0/1), mode(1 cool, 2 heat, 3 vent, 4 auto, 5 dry;
  decode anything else as auto), fan(0–5), setTemp×2 (≤80), myZone(0–10),
  freshAir(0–2), rfSysId(≤16).
- 03 zone state: zone(1–10), bit7 open + bits0–6 percent(≤100),
  sensorType(0–4), setTemp×2, measured int, measured decimal(0–9). On write,
  sensor and measured bytes are 0.
- 04 zone config, 01 zone info, 06 firmware/flush, 07 firmware ack,
  08 error (5 ASCII chars), 0a unit announcement, 12 sensor pairing.

Safety choices already implemented:

- Setpoint writes refused outside **16–32 °C** (the original app's
  thermostat range).
- Inbound records range-checked; invalid ones flagged, not applied.
- Writes to the same register/zone are merged; latest value wins.

## Status

- Milestone 1 (done): protocol core and monitor.
- Milestone 2 (done): `ductbridge` daemon, packaging, CI.
- Milestone 3 (done): HTTP API, then official-app compatibility and the
  tablet-side features. Unit-tested (`cargo test`); smoke-tested end to end (fake CB
  on a pty + the real `advantage_air` Python client + raw curl).
- **First real control box (firmware 6.2, `iZS10.3`) is legacy XML only.**
  It answers every `setCAN` with `<request>Unknown</request><ack>0</ack>`
  and Pings about every 100 ms. Two transports now, chosen per session (see
  "Legacy XML transport" below). `ductbridge --probe FILE` records a box's
  replies to read-only polls (scrubbed FILE + private FILE.raw).
- **The register (CAN2) transport has never run against a real control
  box.** Newer systems likely use it: start with `ductbridge-monitor` and
  listen-only before going active.

Bridge behaviour worth knowing (beyond the session rules above):

- Listen-only never calls the session; it learns registers passively from
  `getCAN 1` frames addressed to the tablet. `Handle::queue_write` refuses.
- Active: only the last Ping in a read is answered, and only if nothing
  frame-like (a `<`: a frame, partial or malformed frame) followed it (slot
  gone / another tablet). Whitespace and line noise without `<` (e.g. a byte
  from RS-485 driver turnaround) are allowed. Bad-CRC Pings are ignored.
- Primary unit: the aircon-typed unit that reports register 05 (type 08
  also covers RF devices, so an announcement is only a first guess). Every
  announcing aircon-typed unit gets its own unit flush, once per session,
  also if it announces after the session went Steady. If the dump never
  completes (e.g. the unit flush is never confirmed), the session goes
  Steady after 30 Pings (every Ping counts, including ack/resend slots).
- Our own frames read back within 1 s are counted as echoes; any other
  tablet-side frame (`setCAN`/`ackCAN`/`getSystemData`) is counted as
  foreign and warned about (rate-limited). It does not stop transmitting.
- Writes are refused until the session is `Steady` and must have dest 01.
  Channel commands are only drained into the session while it is `Steady`
  (so writes buffered across a reconnect wait for the new session).
  On reset, unconfirmed client writes (in flight or queued in the old
  session) are carried over and re-queued once the new session is `Steady`;
  old-session registers 06/07 are dropped since the new session redoes them.
- Unknown system-status mode codes decode as auto, not as invalid.
- On serial errors the daemon reopens the port every 5 s and restarts the
  session; the register mirror, liveness and counters are kept.

## Milestone 3 — port-2025 HTTP API (done)

Shape sources: aa_interop `docs/tablet_api/README.md`, Home Assistant's
`advantage_air` integration and its test fixture, and the `advantage_air`
PyPI client. Behaviour worth knowing:

- `getSystemData` returns `aircons.ac1` (one unit), empty `myLights`/
  `myThings`, and a `system` block (`rid` = config `system_id`, which HA uses
  as unique id; `sysType` = config `sys_type`, default "MyAir5": the official
  app says "unable to determine system type" for unknown types). It answers **503** (after waiting up
  to 3 s; the Python client does not retry non-200) until discovery is
  complete: register 05, register 01, and 03 + 04 for every zone. HA only
  creates entities (zones, motion/RSSI sensors) on its first good read. If
  01/04 are still missing 30 s after the unit was first seen
  (`DISCOVERY_GRACE`), it serves what it has, but never a zone without 03.
  It also answers 503 (and `setAircon` refuses) while the unit is offline.
- Names: set by clients (`info.name`, `zones.zNN.name`, `system.name` in
  `setAircon`, or `/setMySystem`) and kept in the state file; else config
  (`system_name`, `aircon_name`, `zone_names`). ≤ 32 chars, control chars
  stripped. Zone `type` is 1 when the zone has a sensor (03 byte 2 > 0).
- Official phone app: discovery needs `system.mid` (see below), `name`
  and `myAppRev`; `myAppRev` (config `my_app_rev`, default "15.1548") and
  `aaServiceRev` (`aa_service_rev`, default "14.118") match a current
  original tablet; lower ones make the app offer an upgrade (the app parses
  the major and wants ≥ 13). Its zone objects carry `number` (must match the
  key) and `tempSensorClash` (ignored). Every aircon needs `info.uid` (the
  app crashes without it); unit unknown → 503, never null or empty.
  `system.mid` = `info.uid` = `api::unit_id`, as the original tablet
  (issue 62): register boxes the unit id as 5 lowercase hex digits, as in
  the records; legacy boxes the `<mac>` as received, whitespace trimmed
  (`BusState::legacy_mac`, only when it is 5–32 hex digits ending in the
  unit id, else the 5-digit form). `system_id` sets only `rid`. Nothing
  persisted is keyed on either. On a reconnect the bridge hands the new
  session the old unit and `<mac>` (`Session::set_legacy_hint`), used if
  the reply that switches it to legacy has no usable `<mac>`; a known
  `<mac>` is never cleared. Without either, the session starts on the
  placeholder unit `07:00001` and the first reply with a usable `<mac>`
  replaces it (`Event::LegacyUnit`; the bridge forgets everything under
  the placeholder, `BusState::forget_unit`).
- Wire↔JSON: mode 1 cool, 2 heat, 3 vent, 4 auto, 5 dry; fan off/low/medium/
  high/auto/autoAA (0–5); fresh air none/off/on (0–2).
- `setAircon` accepts `{"aircons":{"ac1":…}}` and the Python client's
  `{"ac1":…}`; query parsed leniently (raw or percent-encoded). Writes merge
  over current register values; all-or-nothing; unsupported fields
  (lights, things) are rejected with
  `{"ack":false,"reason":…}`.
  Reply is always HTTP 200 with `ack`. Known tablet endpoints that are not
  supported (`setLights`, `setThings`, `setZoneSensor`, `setSnapShot`,
  `setClock`, `setZoneTimer`, `setSystemData`) answer the same way, 200
  `ack:false` with a reason (logged at info); other unknown paths 404. Filter: `filterCleanStatus` is reported from
  the box's flag (register 01 byte 6; legacy `filterCleanWarning`), so
  apps show the box's filter warning. `filterCleanStatus: 0` resets it
  (untested on hardware; logged "unverified"): register boxes get register
  01 back with header `0x11`, bytes 1–5 echoed from the box's latest 01
  (refused if none or invalid) and byte 6 = 0 (`registers::filter_reset`,
  aa_interop `04-registers.md`); legacy boxes get
  `setSystemData?filterCleanWarning=0` (the transport sends only that,
  never the zone bytes). No optimistic update: the pending write clears
  when 01 shows the flag 0 (logged); a confirmed reset whose next two 01s
  (the first may predate it) still show the warning is logged as not
  taken and dropped (`BusState::stale_reports`).
- `setAircon` / `Handle::submit` return a `Plan`: writes plus an optional
  new `AppState`, applied together under the state lock (refused as a whole
  in listen-only mode or before Steady). `app_version` bumps on change.
- `getSystemData` shows a fresh pending write straight away for system
  status (05) and zone state (03): `View::status_shown`/`zone_shown`. HA
  re-reads 0.5 s after `setAircon` and otherwise polls every 15 s, and a
  legacy box re-reads one zone per Ping, so echo-only reporting left HA up
  to ~18 s behind a tap. Zones take only open, damper % and setpoint from
  the pending write; sensor type and measured temperature stay the box's.
  A dropped write or the 30 s TTL reverts to the box's report. Control logic
  (`features`, timers) still reads the box's report via `status`/`zone`.
  The filter reset is not shown early (see above). `setAircon` builds on
  *pending* desired values (`BusState::pending`, set by `Handle::submit`),
  so back-to-back partial updates don't undo each other. Planning and
  queueing happen under one lock. Each submission gets a sequence number
  that travels as the write's tag through the channel and the session
  (`TaggedWrite`; superseded queued writes just lose their tag). Only events
  for the pending entry's own sequence number touch it: `WriteConfirmed`
  marks it (no clearing, since earlier reports may predate it), a later
  reflecting report clears it in `observe`, and `WriteDropped` clears it.
  Anything for an older sequence number is ignored. 30 s TTL as a backstop.
  Carried writes keep their tags across a reset.
- `json` parameter: parsed raw first (literal `+`), then percent/form-
  decoded. Keys next to `aircons` are rejected. MyZone can be moved but
  not switched off (`myZone: 0` while one is set) and its open room cannot
  be closed (`api::my_zone_rules`, ack false; the real legacy box ignored
  both); scenes leave such settings out with a warning. Range checks apply to
  client-sent setpoints; an unchanged setpoint is resent as the box reported
  it. Zone keys must be the canonical `z01`–`z10` (aliases like `z1`
  would write a zone twice).
- Request guard (`src/guard.rs`, issue 44; every path, before routing):
  `Sec-Fetch-Site` `cross-site`/`same-site` → 403 (config
  `block_cross_site`, default on; absent, `same-origin` and `none` pass;
  browsers send it only to HTTPS/localhost, so plain-HTTP LAN requests,
  e.g. an `<img>` GET, are not covered: no header tells them apart from an
  app's); an unknown host → 421 (not 403: the companion app reads 403
  behind Cloudflare as a refused token);
  `Host` (config `host_check`, default on) must be absent, an IP literal
  (any subnet, IPv6 in brackets), `localhost`, a dotless name, end in
  `.local`/`.lan`/`.home`/`.home.arpa`/`.internal`/`.localdomain`/
  `.localhost`, or be in `allowed_hosts` (exact, case-insensitive, no
  port; e.g. the Cloudflare tunnel's host name, which `cloudflared`
  passes on). Refusals: JSON `error`, logged at warn once a minute with a
  count (`http::Shield`). Apps, HA and curl send no `Sec-Fetch-*`. The
  debug log shows `Origin`/`Sec-Fetch-Site` when sent, to find out whether
  the official app sends `Origin` before refusing cross-origin `Origin`s.
- HTTP: one 5 s deadline for the whole request head; 16 KiB cap checked on
  complete heads too. The debug log masks `fcmToken`, `uid` and
  `deviceName` query values (the app sends them with `getSystemData`).

## Tablet-side features

State in `AppState` (`src/state.rs`), persisted to `state_file` (default
`/var/lib/ductbridge/state.json`; systemd `StateDirectory=ductbridge`) by
the daemon's controller thread when `app_version` changes. Missing or
corrupt file → defaults + warning; out-of-range values repaired on load.
The controller runs `features::evaluate` every 30 s and on every state
change, and timers once per second through `features::TimerClock` (each
timer's minute runs from when it was set, never counting the interval in
which it was set: every client assignment, even to
the same value, bumps `count_down_to_on/off_gen`; `Due` carries the
generation and `tick_timers` only decrements a timer whose generation still
matches under the submission lock), all through `Handle::submit` (so nothing runs in
listen-only mode or before Steady; timers pause then). A failed save is
retried every second (logged once). Local time comes from libc `localtime_r`, and only
while the kernel reports the clock NTP-synchronised (`adjtimex` ≠
TIME_ERROR; a Pi has no RTC). Unsynchronised → `evaluate(.., None)`: quiet
night does not start, a running one waits, and the daemon warns once. The
service deliberately does not wait for time sync at startup (aircon
control must not depend on the internet).

- Offered features (config `features`, default all four:
  `climate_control`, `myauto`, `quiet_night`, `my_fan`; `Offered`, in
  `BusState::offered`). Some original tablets do not offer all four (quiet
  night is the app's MySleep$aver), and HA only creates controls for the
  `*Enabled` keys it sees. MyFan was always offered before 0.13, so an
  older config listing `features` hides it until `my_fan` is added. MyFan
  not offered: `aaAutoFanModeEnabled` left out, `myFanSpeedIsRunning`
  false, the box's fan reported, `autoAA` refused (scenes leave it out);
  one that was running is replaced by auto fan (or low) and unselected
  (`features::fan_fallback`). A feature not offered: its settings keys are left
  out of `getSystemData` (`*IsRunning` stays), `setAircon` refuses them and
  mode "myauto" (`ack:false`), and the planner sees it as off
  (`Offered::effective`; a running quiet night ends and restores), but its
  saved setting is kept in the state file.
- Register 02 (aa_interop): `info.unitType` = byte 0 (legacy:
  `zoneStationHasUnitControl`; the real box reports 25, as its tablet did);
  `activationCodeStatus` = byte 1 (legacy: `activationCodeStatus`) as the
  strings the official app expects, 0 `noCode`, 1 `codeEnabled`, 2
  `expired`, others omitted (1/2 unverified; older docs swapped them);
  `dbFWRevMajor`/`dbFWRevMinor` = bytes 2–3, register boxes only (no XML
  tag; the app only shows them). All omitted until the box reports 02.
  The official app needs `unitType` to show Dry and MyFan.
- MyFan (fan "autoAA") is run by ductbridge, as on the original tablet:
  the box never gets fan 5 (the real box refused it; the legacy transport
  refuses to send it). The app's options switch it with
  `aaAutoFanModeEnabled` (stored, `AppState::my_fan_enabled`, default off,
  always reported); `fan: "autoAA"` selects it (`my_fan_selected`; any
  other fan clears it), and the app then sees `autoAA` and
  `myFanSpeedIsRunning: true` whatever speed the box has. The speed
  (`features::my_fan_speed`, ductbridge's own design; tuning in
  `AppState::my_fan`, validated on load): each zone's air demand (closed 0;
  no sensor: damper %; sensor: vent or MyZone 100, else 0 at/past setpoint,
  100 beyond `band` (1 °C), `min_open` (30) up to 100 in between; error
  cool m−set, heat set−m, auto |m−set|); average over all zones → low ≤ 50,
  medium ≤ 75, else high, 5-point hysteresis; worst open sensor zone floor
  ≥ 1.5 °C → high, ≥ 0.5 °C → medium (0.2 °C hysteresis). Dry → low; quiet
  night running → low; switched off but selected → auto, or low when the
  box has no auto fan. Recomputed in `features::evaluate` (30 s and on
  state changes) and at once in `setAircon`, merged into the same status
  write as MyAuto/climate control, sent only on change; logged at debug.
  Room weights cap the speed last (over the floor; not dry/quiet night,
  already low): `weights` (zone → 0–100, unset 100), the open zones'
  total ≤ `weightLowMax` → low, ≤ `weightMediumMax` → at most medium
  (both 0 by default: no cap); `weightByDamper` counts a sensorless zone
  by its damper % (sensor zones fully: the box reports no real damper
  position for them). No constant-zone top-up. Auto fan (`BusState::auto_fan_ok`): config
  `auto_fan` = `auto` (default: by the unit type the box reports,
  `features::unit_has_auto_fan`, only types observed on a real system,
  so far 0x19 Samsung DVM = yes; unlisted or unreported = yes) / `true` /
  `false`. Without one: `setAircon` fan "auto" refused, scenes leave it
  out, a fan reported on auto is set to low (`fan_fallback`), MyFan
  switched off uses low. A legacy box refusing `fanSpeed=4` sets
  `BusState::auto_fan_unsupported` (warned: check `auto_fan`); with `auto`
  that counts as no auto fan until restart (`true` still overrides), and is reported by
  the open `GET /ductbridge/capabilities` (`autoFan`, `autoFanRefused`;
  no login, for the companion app). The old `myfan` key is accepted and
  ignored (warning).
- Scenes (`AppState::scenes`, `src/scenes.rs`). The official app uses
  `GET /setLightScene?json={scene}` and `/runLightScene?json={scene}` (only
  the object's `id` is used) for scenes, aircon-only ones included;
  `/setScene` and `/runScene?json="id"` are the same handlers. Saving adds
  or updates a scene by `id` (`s` + letters/digits, ≤ 16), merging the
  fields sent over the stored ones (a new scene needs a name; names as other
  names, ≤ 32); `name: ""` deletes it (also when already gone, so a
  retried delete succeeds); at most 32 scenes, 8 KiB each.
  `aircons` is format-checked on save (types/ranges as `setAircon`; unknown
  fields kept); whether the system can take it is decided on run. `freshAir`
  is stored as `freshAirStatus`. Stored as sent (unknown fields, `lights`,
  `canMessages` etc. kept) and reported in `getSystemData.myScenes` with
  `scenesOrder`. Built-ins `s0`–`s4` (MyUndo, MyWelcome, MyGoodbye, MyEco,
  MySunset) are kept in `scenes` but never in `scenesOrder` (removed on
  load too): the app draws them itself, can only edit a scene through its
  list entry, and showed a listed one twice; built-ins were never editable
  from the phone. s1–s4 always exist at their defaults (empty `aircons`,
  `lights`, `monitors`; added on load too); s0 only once a scene has run.
  The original only switched light groups with s1/s2/s4, so a built-in with
  no aircon settings runs as a no-op (info). `GET
  /ductbridge/resetScene?id=sN` puts a built-in back to its default (s0 is
  cleared); custom scenes are deleted with an empty name. Built-ins do not
  count towards the 32-scene limit. Saving `s0` is refused (MyUndo is
  ductbridge's own snapshot). Saving one of s1–s4 keeps its own
  name and takes only `aircons`, `lights`, `things`, `monitors`, `sonos`,
  `canMessages` (each sent one replaces the stored value whole, others are
  kept; `s4` also `timerEnabled`/`myTimeEnabled`); deleting or renaming one
  is refused. MyUndo: before running any other scene, the current aircon
  state (what the box reports; on/off, mode incl. myauto, fan, setpoint,
  MyZone, fresh air, each zone's open/percent/setpoint) is saved into `s0`,
  so running `s0` restores it. The app runs scenes with
  `runLightScene?json={"canMessages":"","id":"s1","name":"MyWelcome"}`. Observed shape: `startTime`/`airconStopTime` minutes after
  midnight, `activeDays` bitmask with bit 0 = Sunday.
  Running (`scenes::run`: `GET /runScene?json="id"`, `runNow: true` in
  `setScene`, or the timer) applies `aircons.ac1` through `set_aircon`
  (same validation, all-or-nothing), keeping only state/mode/fan/setTemp/
  myZone/freshAirStatus and zone state/value/setTemp, and leaving out what
  the system cannot take (MyZone or zone setpoint on a sensorless zone,
  zones it lacks, fresh air "none"; one warning each, via `Plan::warnings`). `airconStopTimeEnabled` sets
  `AppState::scene_stop` if the stop time is later the same day (else
  logged, unverified). `scenes::tick` (controller, every evaluation, via
  `BusState::local`, which the daemon sets each second and is `None`
  while the clock is unsynchronised): the stop turns the unit off within 5
  min of its minute (missed → cleared); a scene with `timerEnabled` runs on
  a day in `activeDays` within 5 min after `startTime`, once a day
  (`AppState::scene_last_run`), one scene per evaluation. Lights, things,
  Sonos etc. are stored, never acted on.
- Events (`AppState::monitors`, `src/monitors.rs`, MyPlace `myMonitors`):
  `GET /setMonitor?json={…}` adds or updates by id (1–16 letters/digits),
  merging top-level fields; `name: ""` deletes (idempotent); at most 32,
  8 KiB each;
  unknown fields kept. Reported as `myMonitors {monitors, monitorsOrder}`.
  Fields: `monitorEnabled`, `monitorSummary`, `activeDays` (bit 0 Sunday),
  `startTime`/`endTime` (minutes; equal = all day; a window crossing
  midnight belongs to the day it started), `events`, `actions`. Only
  `events.zoneTempEnabled` fires (`zoneTempThresholdValue`,
  `zoneTempBelowThresholdSelected`, `zoneTempAirconId` "ac1" or none): any
  open sensor zone (within the reported zone count) past the threshold,
  inside the days/window, edge-
  triggered (`AppState::monitor_active`: id → local day its window started,
  so a restart in the same window does not refire but a later window does,
  even if the gap was missed; re-armed once every such zone is back by
  0.5 °C; the window opening while past it counts as an edge). One firing
  per evaluation; another event true at the same time stays inactive and
  fires on the next. Not evaluated while `api::view` fails (discovery
  incomplete, unit offline). Firing records `events.lastTriggeredTimestamp` (Unix
  seconds, unverified unit; kept over client saves) and applies
  `actions.aircons` when `actions.airconsEnabled`, through
  `scenes::apply` (MyUndo first, unsupported settings left out). Other
  `…Enabled` triggers/actions are stored and logged once on save, never
  fired. `monitors::tick` runs in the controller each evaluation (one
  firing per evaluation) and needs `BusState::local` (NTP-synced clock).
- Timers: `countDownToOn/Off` minutes (int or numeric string, ≤ 720); at 0
  turn on/off. Setting one does not clear the other (unverified).
- Climate control (`climateControlModeEnabled`): when on, cool/heat, not
  quiet, not MyAuto: MyZone = open sensor zone with the largest positive
  error (heat: set − measured; cool: measured − set); else unchanged.
- MyAuto (`myAutoModeEnabled`; mode "myauto" also enables it, as the
  official app may not send the flag first): the box only sees cool or
  heat; reported as mode "myauto" with `myAutoModeCurrentSetMode`. Targets
  cool 20–32, heat 16–28, gap ≥ 4 (client values rejected if invalid;
  stored invalid values reset to 24/20). Too hot = measured ≥ cool + 0.5
  → cool, MyZone hottest, setTemp cool target; too cold = measured < heat →
  heat, coldest, heat target; both → stay in the current mode (unverified);
  none → keep. Every sensor zone's setpoint follows the active target. Any
  other mode, or disabling, leaves MyAuto.
- Quiet night (`quietNightModeEnabled`, the app's MySleep$aver), tuned by
  `AppState::sleep_saver` (`SleepSaverSettings`, validated on load; times
  "HH:MM" in JSON, a bad one only resets these settings): window `start`/
  `end` (default 22:00–06:00, may cross midnight), `nightMode` `vent`
  (default) or `lowFan`, `coolEnough` 0.5, `tooWarm` 1.5,
  `minSwitchMinutes` 20, `rooms` (zone number → `ignore`, `coolEnough`,
  `tooWarm` overrides; an ignored zone neither delays the start nor
  resumes cooling; sending `rooms` replaces the whole map). Starts in the window when on and cooling
  (unverified trigger) once every counted open sensor zone is within its
  `coolEnough` of its setpoint (else keeps cooling and re-checks): saves 05 + all 03
  payloads; vent: mode vent, setTemp 16 °C if MyZone 0, sensor zones
  16 °C, open percent zones 100 %; lowFan: fan low only. Written once at
  start (user changes overnight stick). While running and on, an open
  sensor zone `tooWarm` above its saved setpoint resumes cooling: the
  saved settings are restored and running ends (enabled stays), so the
  start rule brings the night mode back once cool enough. Both switches
  at most once per `minSwitchMinutes` (`AppState::quiet_night_switched`,
  local days × 1440 + minute; cleared when the night is over). Ends at the
  window's end or when disabled: restores mode/fan/setpoint/MyZone/fresh
  air and zones, leaves on/off as is (whether the original turns the unit
  off is unverified). Climate control and MyAuto pause while it runs.
- ductbridge settings API (`src/settings.rs`, for the web and companion
  apps): `GET /ductbridge/settings` →
  `{"mySleepSaver":{…},"myFan":{…},"diagnostics":{"missingHours":6}}`; `GET
  /ductbridge/setSettings?json={…}` merges the fields sent (unknown ones
  refused, all-or-nothing, range-checked) and replies `ack` plus the
  settings. Applied with `Handle::update_app` (no bus writes, so also in
  listen-only mode or before Steady). Behind the web app's login.
- Web app (`src/web.rs`, page `src/web/index.html`, embedded, no external
  scripts): scene editor (via the open `/setScene`/`/runScene` and
  `/ductbridge/resetScene`; "—" fields are left out so they stay
  unchanged on run), MySleep$aver/MyFan settings, status, account. Login
  (config `web_auth`, default on; `web_auth_file`, default
  `/var/lib/ductbridge/web_auth.json`): first visit `POST
  /ductbridge/setup` {user, password} (user ≤ 32, password 8–128) stores an
  Argon2id PHC hash (0600, atomic); `POST /ductbridge/login`, `/logout`,
  `/password` {password, newPassword} (ends other sessions). POSTs must be
  `application/json` (no cross-site forms); cookie `ductbridge_session`
  HttpOnly, SameSite=Strict, Path=/ductbridge, 30 days, in memory (max 32).
  10 failed logins per 10 min → 429; 1 s delay per failure. An unreadable
  auth file blocks setup (no re-claim); delete it to reset. `GET
  /ductbridge/auth` → off/setup/login/ok/broken. Every other `/ductbridge/`
  path (settings, setSettings, status, resetScene) needs the cookie; the
  page itself is always served. `web_auth = off`: no login, warned at
  start. The tablet API stays open (apps and HA do not log in). First-claim
  risk on the LAN until the login is set: documented in INSTALL.md.
- Quiet night start/end writes are tracked as a `Transition` of `Step`s
  (target + replaced value, persisted) until the box reflects each one. A
  dropped write (not pending, register still shows the replaced value) is
  reissued; a register changed by someone else is left alone; given up
  after 20 evaluations (~10 min). A stop (disabled / 06:00) supersedes an
  unfinished start: its outstanding writes are dropped and the restore runs
  (`Transition::restore`), rewriting every key the start touched so the
  restore lands after any buffered start write. A fresh pending write is
  waited for even if the mirror matches; client writes drop the steps for
  the registers they write; start transitions are discarded on load unless
  quiet night is running with saved settings. Steps must be zone-consistent (05 → zone 0; 03 →
  both payloads for the step's zone) or the transition is discarded. Climate control and MyAuto wait while a
  transition is in progress. Saved/transition payloads are range-checked
  on load (invalid ones discarded).

- Damper limits (`src/dampers.rs`, unverified, logs "unverified"): `GET
  /ductbridge/setDampers?zone=N&min=A&max=B`, behind the login; never on
  the open API (`setAircon` still refuses `minDamper`/`maxDamper`). Zone
  1–number of zones (register 01), 0 ≤ min ≤ max ≤ 100 in steps of 5, a
  constant zone's max never below its current max. Register boxes:
  register 04 `[zone, min, max, 00, motion config, 00, 00]`, the motion
  config echoed from the box's latest 04; the readings (motion state,
  error flags, RF strength) are never echoed (`registers::damper_limits`;
  refused without a valid 04, which the motion config must come from). Legacy: the same write becomes one command,
  `setZoneData?zone=N&maxDamper=B&minDamper=A` (aa_interop `05-commands.md`),
  the only damper command `is_forbidden` lets through (that exact shape).
  Refused while the unit is offline. No write when the limits asked for
  equal a pending write's (under `PENDING_TTL`), else (none pending) the
  report; an older pending write may still be queued, so it is always
  written then. Asking for the reported values thus undoes a queued change (legacy: the command is always sent and replaces the
  queued one by key). No optimistic update: reply `ack` plus the
  zone's limits as the box reports them; the pending write clears when 04
  shows both values (logged); a confirmed write whose next two 04s
  (the first may predate it) still lack them is logged as not taken and
  dropped (`BusState::stale_reports`). The simulator applies both forms.
- Zone sensor diagnostics (`src/diagnostics.rs`, `BusState::diagnostics`,
  in memory since start): per zone, when the measured temperature (03)
  and RF strength (04 byte 6) last changed, sensor fitted (03), clash and
  low battery (04 error bits 0, 1); the last 20 flag changes with every
  zone's temperature and RF strength; clash/low-battery changes logged at
  info. A sensor zone with neither changing for `diagnostics.missingHours`
  (default 6, 0.5–72) while another sensor zone's change is flagged "may
  be missing" (warned once). `GET /ductbridge/diagnostics` (login): times
  as seconds ago. Observed on the real box: a silent sensor shows as low
  battery after about 9 minutes; a clash when two transmitters use the
  same System ID and zone.
- Sensor pairing (experimental, aa_interop register 12, issue 13): web
  app only (the box tells only the tablet when a sensor asks to pair, so
  phone `setZoneSensor` stays unsupported). `GET /ductbridge/pairing`
  (status), `pairStart?zone=N`, `pairConfirm`, `pairCancel`, behind the
  login. Refused on legacy XML boxes, in listen-only mode and before
  Steady. Steps (each times out after 2 min): waiting → a register 12
  record from the primary unit with the pair bit (0x40) and a non-zero
  uid → found (user confirms) → attach write `TT 01 unit 12 <uid> <zone>
  000000` through `Handle::submit` → attaching → the zone's 03 reports a
  sensor type and a temperature → done; the uid is kept in
  `AppState::paired_sensors` (zone → 6 hex; a uid moves zones; the box
  cannot report it back). Never writes uid 000000 (spec: pair by zone;
  other notes: detach) and never clears the sensor from other zones. The
  simulator offers sensor 01613d every 20 s while a zone has no sensor
  and applies its attach.

### Legacy XML transport

`src/legacy.rs`, driven by `Session` once the box turns out to be legacy:
a `getSystemData` reply in XML during negotiation, or a `setCAN` answered
`<request>Unknown</request>` (warned once; the register flush is dropped,
client writes carried over). The session then goes Steady and:

- Polls `getSystemData`, then `getZoneData?zone=1..numberOfZones`, one per
  Ping slot, round and round (zones only once the zone count is known).
- Translates replies into the register records the rest of the code reads,
  under unit `07:<last 5 hex of <mac>>` (the full `<mac>` is reported to
  clients only, as `mid`/`uid`): 05 (airconOnOff, mode, fanSpeed,
  centralDesiredTemp, unitControlTempsSetting = MyZone, FAstatus,
  systemID), 01 (numberOfZones, numberofConstantZones, zsConstantZone1-3,
  filterCleanWarning), 06 (CBrev), 08 (airConErrorCode), 03 (setting,
  userPercentSetting, hasClimateControl → sensor type 1, desiredTemp,
  actualTemp) and 04 (min/maxDamper, motionCurrentState, error bits from
  tempSensorClash/hasLowBatt, RFstrength). A missing tag keeps the last
  value. Reply shapes are fixtures from the real box (`legacy::tests`).
- Turns each register write into one command per changed field
  (`setSystemData?airconOnOff|mode|fanSpeed|centralDesiredTemp|
  unitControlTempsSetting|FAstatus=…`, `setZoneData?zone=N&zoneSetting|
  userPercentSetting|desiredTemp=…`; temperatures with one decimal),
  merged per field (latest wins), one per slot ahead of polls. Confirmed by
  a reply with the same `<request>` and no `<ack>0</ack>`; `<ack>0</ack>`
  drops it at once; unanswered → resent up to 3 times, then dropped. A
  write is confirmed when all its commands are. Installer-only settings
  (zone counts, constant zones, activation, PIN, dealer phone, dampers,
  clock, schedules, systemID) can never be sent (`is_forbidden`), except
  the damper limits command from `/ductbridge/setDampers` in its exact
  shape.
- In the spec: `airconOnOff`, `mode`, `zoneSetting`. Observed working on
  the real box (it applied each and reported the new value): `fanSpeed`,
  `centralDesiredTemp`, `unitControlTempsSetting`, zone `desiredTemp`,
  `userPercentSetting`, and `airconOnOff=0` / `zoneSetting=0|1`. Only
  `FAstatus` (fresh air; that box has none) and `filterCleanWarning=0`
  (filter reset; accepted, effect unconfirmed) still log "(unverified
  command)". `mode` (cool, heat, vent, dry) has now been seen working too.
- Zone names stay tablet-side (state file / config); the box's are
  placeholders like "ZONE 1". The box reports `tempSensorClash` 0 where
  the original tablet showed a clash: the tablet works that out itself.
- `GET /ductbridge/status`: version, mode, phase, transport, unit, pings.

### Simulator

`ductbridge --simulate` runs the daemon (active mode) against `sim::SimLink`
instead of the serial port: unit 07:abcde, 4 zones (1–2 with sensors),
fresh air fitted, register 02 (`SIM_UNIT_INFO`, made-up values) in its dump. It answers getSystemData/flushes/writes like a CB,
reports changes in reply to empty polls (an empty `getCAN 1 ` when nothing
changed, as a real box does), re-reports status every 30 s
(keeps the unit online) and drifts sensor temperatures towards the setpoint
while cooling/heating. For trying the phone app / HA without hardware.
`--simulate-legacy` (config `simulate = legacy`) runs the same system as an
older XML-only box shaped like the real one's probe replies: XML
`getSystemData`/`getZoneData` (zones above its 4 get `<ack>0</ack>`), one
reply per `setSystemData`/`setZoneData` command echoing the new state,
`<ack>0</ack>` for anything else (installer settings), `<request>Unknown
</request>` for `setCAN`, unit type 25, Ping every 150 ms. It accepts
MyFan (`fanSpeed=5`).

### Tested on the legacy box

- Discovery and `getSystemData`: unit id, 8 zones with sensors, `unitType`
  25, `activationCodeStatus` `noCode`, filter status.
- With the unit off (test script, everything put back afterwards): modes
  cool, heat, vent and dry; fan low, medium, high and auto; the main
  setpoint; a zone's setpoint; opening a zone. Earlier: MyZone, zone
  percent and closing zones. Turning the unit on and off from the phone app.
- Fan 5 (MyFan) is refused by the box, so ductbridge runs MyFan itself.
- Both timers can be set at once (ductbridge's behaviour; whether the
  original tablet did the same is not known).
- Renaming the system and a zone from the official phone app (seemed to
  work; which request the app used was not checked in the log).
- Filter reset command: the box accepts `setSystemData?filterCleanWarning=0`
  (`<ack>1</ack>`) and refuses a made-up field (`<ack>0</ack>`); whether it
  clears an active warning is not known yet.

Not tested yet on a real box: events (myMonitors) firing, scenes from the app (add, edit, run, timer,
stop time), MySleep$aver overnight, MyAuto with rooms both too hot and too
cold, climate control, filter reset with the warning on, fresh air (that
box has none), MyFan's speed choices, Home Assistant, and the app over the
VPN. Nothing has been tested on a newer (register) box.

### Verify on install day

Each logs a line containing "unverified" when it acts.

- Events: what the official app sends to `/setMonitor` (field names as
  implemented?), and whether it reads `lastTriggeredTimestamp` as Unix
  seconds; an event fires once when a room crosses its threshold.

- Request guard (issue 44): at `log_level = debug`, the official app's
  requests show no `[Origin: …]` (else an `Origin` check would break it).
- `mid`/`uid` (issue 62): the official app still finds the system after
  the upgrade (it may list it as new once), and on a legacy box accepts
  the 12-digit `<mac>` as `info.uid`.
- Timers: whether the original tablet also kept both running.
- `/setMySystem` is what the app uses to rename the system (renaming
  worked from the app; the request was not checked in the log).
- MyAuto tie-break (zones too hot and too cold): stays in its current mode.
- Quiet night start trigger (on + cooling in the window, zones cool enough).
- Quiet night end: restore only vs also turning the unit off.
- Filter reset (needs the warning on): app reset → the log says whether
  the box then reports the warning cleared. Legacy: the real box answered
  `setSystemData?filterCleanWarning=0` with `<ack>1</ack>` and a made-up
  field with `<ack>0</ack>` (so it knows the field), but the warning was
  already 0. Register boxes: register 01 reset needs a register box to
  confirm.
- Dry and MyFan appear in the app once `unitType` is reported. On the real
  box `mode=5` (dry) works and `fanSpeed=5` is refused (hence MyFan is run
  by ductbridge). MyFan's speed choices on a real system: tune
  `AppState::my_fan` from the logged demands.
- Register box (a friend's newer system, not yet run): compare the original
  tablet's `getSystemData` info block and a `ductbridge-monitor` capture of
  register 02 with ductbridge's `unitType`, `activationCodeStatus`,
  `dbFWRevMajor/Minor` (INSTALL.md "Newer control boxes").
- Damper limits: legacy `setZoneData?zone=N&maxDamper=B&minDamper=A` is
  accepted and the next `getZoneData` shows both values (log line "damper
  limits: zone N now reports …"); once it works, record it under "Tested
  on the legacy box". Register boxes: the register 04 write (needs a
  register box).
- Sensor diagnostics: the "may be missing" time (6 h) on a real system.
- Sensor pairing (register boxes, `src/pairing.rs`, web app Sensors tab):
  the box's register 12 request arrives while waiting, the attach write
  is accepted, and the zone's 03 then reports the sensor.
- Scenes: the app's add/edit/run requests are `setLightScene`/
  `runLightScene` as implemented, and MyWelcome/MyGoodbye stay visible with
  saved custom scenes listed; a scene timer starts it on its days; the stop time turns the
  unit off; a manual run after the stop time does not stop it the next day.

## Companion app (`app/`)

Flutter (3.50, `package:material_ui`), Android, iOS and Linux (prefers X11/
XWayland: native Wayland drew far too big on KDE with fractional scaling;
comfort switch descriptions sit behind info buttons). Uses the
tablet API (`getSystemData`, `setAircon`, `runScene`, `setScene`,
and `setMonitor`, which needs ductbridge 0.11; renames go through
`setAircon` `system.name`, not `/setMySystem`, so ductbridge's
"unverified endpoint" log line still shows the official app), plus
ductbridge's own paths behind the web login (`state/admin.dart`,
`DuctbridgeAdmin`): `POST /ductbridge/login` (JSON) → session cookie,
kept with the username/password in the keystore (`SettingsStore.loadLogin`)
and reused across starts; logged in again once on a 401 (one login in
flight, shared by concurrent requests); a saved login refused with 401 is
removed from the keystore and not retried until the user logs in
(failures count towards ductbridge's lockout), a 429/409 is reported and
retried later; a login is resent remotely only if home was demonstrably
not reached (`UnreachableException.maybeSent`: false only for a refused /
unroutable connection); a login still on its way at logout is ended
(generation count); the login remembers the addresses it was used with
(`Login.at`, home host:port / remote origin; a login saved before that
counts for the current ones), and saving a new address asks "Keep" (the
default: a renamed Pi or new IP) or "Forget" (another system: logs out,
and the address is not saved if the keystore refuses) before it is sent
there (`loginNeedsConfirm`); a refused login no longer shows as saved
(its username is kept for the login screen); tuning forms are locked while saving; an unreachable ductbridge shows
"Cannot reach ductbridge" with "Try again" (`AdminAuth.failed`), not a
login prompt; a new login logs out
the previous session; "forget" clears locally, then `POST
/ductbridge/logout`s (2 s at most); at login,
a non-JSON redirect/401/403 through Cloudflare is `AccessDeniedException`; `/ductbridge/auth` off/setup handled. A
ductbridge 401 is told apart from Cloudflare's by its JSON body
(`LoginRequiredException`). Settings screens: login, system name, Status
(getSystemData + `/ductbridge/status`), Sensors (getSystemData +
`/ductbridge/diagnostics`), Auto mode and fan (`ui/auto_screen.dart`:
the official app's MyAuto/MyFan options through `setAircon`; the main
screen has one Auto mode and one Auto fan, which send `myauto`/`autoAA`
when those are on, else `auto`; no fan Auto when
`/ductbridge/capabilities` (fetched once each time ductbridge is reached
again; absent on older versions = all offered) says `autoFan: false` and
MyFan is off; `autoFanRefused` shows a warning), Quiet night and Auto fan tuning
(`/ductbridge/settings`/`setSettings`), Zone balancing
(`/ductbridge/setDampers`, needs ductbridge 0.12). Scenes and Events screens (app
bar) add, edit and delete them (`ui/scenes_screen.dart`,
`ui/events_screen.dart`, shared `ui/schedule_widgets.dart`); editors only
send the fields they edit and keep unknown ones (an existing event keeps
its `zoneTempEnabled`, `zoneTempAirconId`, and gets no `ac1` action it did
not have; a scene keeps its stored start/off times while their switches
are off); a new item's id is chosen
once per editor, so a retried save never duplicates; a scene's off time is
independent of its schedule and must be after a scheduled start; built-in
scenes keep their name and send only `aircons` (cleared = `{}`). Home (`LocalEndpoint`): direct HTTP, refuses
non-private addresses on every request (names are resolved; every address
must be private). Remote (`AccessEndpoint`): Cloudflare Access, HTTPS +
`CF-Access-Client-Id/Secret` headers, token only in the platform keystore
(`SecretStore`; Linux needs a Secret Service, else saving is refused);
redirect/401/403 → `AccessDeniedException`. Both set: `FailoverClient`
(home first with 3 s timeout, remote on unreachable/not-allowed, home
rechecked every 60 s; `setAircon` resent remotely, scenes not). Tunnel and
Access setup in INSTALL.md section 9. Changes are shown optimistically
(`PendingChanges`, 25 s) until a poll reflects them; setpoints/percent are debounced. Every
change: `dart format`, `flutter analyze`, `flutter test` must pass (run in
`app/`); add tests with each fix or feature.

## Next: milestone 4 — install

Multimeter check of pins, connect A/B/GND only, unplug the original tablet
(keep it as a fallback), run `ductbridge-monitor` first, then the daemon,
then test with the phone app and Home Assistant.

## References

- https://github.com/gundy/aa_interop — protocol spec (GFDL)
- https://github.com/retsimx/cb-daemon — Rust reference implementation (MIT)
- https://github.com/iduno/MyPlace — Java implementation
- https://www.home-assistant.io/integrations/advantage_air/
