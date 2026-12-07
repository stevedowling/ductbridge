//! Damper limits (min/max opening per zone), an installer setting the
//! logged-in `GET /ductbridge/setDampers?zone=N&min=A&max=B` may change
//! (web app, companion app). Never offered on the open tablet API, where
//! `minDamper`/`maxDamper` stay refused. Untested on hardware: every
//! request logs "unverified".
//!
//! - Register boxes: register 04 `[zone, min, max, 00, motion config, 00,
//!   00]`, the motion config echoed from the box's latest 04; its readings
//!   (motion state, error flags, RF strength) are never echoed
//!   ([`crate::registers::damper_limits`]).
//! - Legacy boxes: the same write becomes one command,
//!   `setZoneData?zone=N&maxDamper=B&minDamper=A` ([`crate::legacy`]).
//!
//! No optimistic update: `getSystemData` shows the new values once the box
//! reports them. Once the write is confirmed, a report showing the limits
//! logs that they took; two reports without them (the first may predate
//! the write) log that they did not (see `BusState::observe`).

use std::time::Instant;

use serde_json::{json, Value};

use crate::bridge::{BusState, Plan, PENDING_TTL};
use crate::registers::{damper_limits, ZoneConfig, ZoneInfo};

/// The write for `zone`'s new limits, after the checks: zone 1–number of
/// zones; 0 ≤ min ≤ max ≤ 100, multiples of 5; a constant zone's max never
/// lowered (it keeps air flowing through the unit). No write when the
/// limits asked for are already the desired ones (a pending write, else
/// the box's report), so asking for the reported values again undoes a
/// change still on its way.
pub fn plan(st: &BusState, zone: u8, min: u8, max: u8, now: Instant) -> Result<Plan, String> {
    let (t, u) = st.unit.ok_or("the control box has not been found yet")?;
    // Not queued for an offline box: it could apply long after the reply.
    if !st.is_online((t, u), now) {
        return Err("aircon unit offline (no registers seen recently)".into());
    }
    let info = st
        .registers
        .get(&(t, u, ZoneInfo::REG, 0))
        .and_then(|r| ZoneInfo::decode(r).ok())
        .ok_or("the control box has not reported its zone configuration (register 01)")?;
    if !(1..=info.zones).contains(&zone) {
        return Err(format!("zone must be 1-{}", info.zones));
    }
    if min > max || max > 100 || min % 5 != 0 || max % 5 != 0 {
        return Err("min and max must be 0-100 in steps of 5, min not above max".into());
    }
    let current = st
        .registers
        .get(&(t, u, ZoneConfig::REG, zone))
        .ok_or_else(|| {
            format!("the control box has not reported zone {zone}'s configuration (register 04)")
        })?;
    let cfg = ZoneConfig::decode(current)
        .map_err(|e| format!("register 04 from the box is invalid: {e:?}"))?;
    let constant = info.constant_zones[..info.constant_count as usize].contains(&zone);
    if constant && max < cfg.max_damper {
        return Err(format!(
            "zone {zone} is a constant zone: its max may not go below {} %",
            cfg.max_damper
        ));
    }
    // Nothing to write only when the limits asked for are what a fresh
    // pending write, or else (none pending) the box, already has. A pending
    // write past `desired`'s TTL may still be queued: always write then, to
    // undo it (reported values) or to send it again.
    let key = (t, u, ZoneConfig::REG, zone);
    let unchanged = match st.pending.get(&key) {
        None => (min, max) == (cfg.min_damper, cfg.max_damper),
        Some(p) if now.saturating_duration_since(p.accepted) < PENDING_TTL => {
            (min, max) == (p.record.payload[1], p.record.payload[2])
        }
        Some(_) => false,
    };
    if unchanged {
        return Ok(Plan::default());
    }
    let w = damper_limits(current, min, max)?;
    let log = if st.legacy {
        format!(
            "damper limits requested: zone {zone} min {min} max {max}: setZoneData?zone={zone}&maxDamper={max}&minDamper={min} (unverified)"
        )
    } else {
        format!("damper limits requested: zone {zone} min {min} max {max}: register 04 write {w} (unverified)")
    };
    Ok(Plan {
        writes: vec![w],
        log: vec![log],
        ..Plan::default()
    })
}

/// A zone's limits as the box reports them, for the reply.
pub fn zone_json(st: &BusState, zone: u8) -> Value {
    let c = st.unit.and_then(|(t, u)| {
        st.registers
            .get(&(t, u, ZoneConfig::REG, zone))
            .and_then(|r| ZoneConfig::decode(r).ok())
    });
    match c {
        Some(c) => json!({"zone": zone, "minDamper": c.min_damper, "maxDamper": c.max_damper}),
        None => json!({"zone": zone}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{Bridge, TxMode};
    use crate::frame::encode;
    use crate::session::Phase;

    /// Unit 07:abcde, 3 zones, zone 3 constant; zone 2 min 5 max 100,
    /// zone 3 min 0 max 50.
    fn st() -> BusState {
        let t = Instant::now();
        let (mut b, h) = Bridge::new(TxMode::ListenOnly, t);
        b.on_bytes(
            &encode(
                "getCAN 1 0703abcde0501010330000100 0703abcde0120030103000000 \
                 0703abcde0402056402010050 0703abcde0403003200000000",
            ),
            t,
        );
        let mut st = h.snapshot();
        st.mode = TxMode::Active;
        st.phase = Some(Phase::Steady);
        st
    }

    #[test]
    fn writes_register_04_with_the_other_bytes_echoed() {
        let p = plan(&st(), 2, 10, 90, Instant::now()).unwrap();
        assert_eq!(p.writes.len(), 1);
        assert_eq!(p.writes[0].to_string(), "0701abcde04020a5a00010000");
        assert!(p.log[0].contains("register 04 write") && p.log[0].contains("unverified"));
        // Unchanged: no write.
        assert!(plan(&st(), 2, 5, 100, Instant::now())
            .unwrap()
            .writes
            .is_empty());
        assert_eq!(
            zone_json(&st(), 2),
            json!({"zone": 2, "minDamper": 5, "maxDamper": 100})
        );
    }

    #[test]
    fn asking_for_the_reported_limits_undoes_a_pending_change() {
        let mut s = st();
        let now = Instant::now();
        let w = plan(&s, 2, 10, 90, now).unwrap().writes[0];
        s.pending.insert(
            (7, 0xabcde, ZoneConfig::REG, 2),
            crate::bridge::Pending {
                record: w,
                seq: 1,
                accepted: now,
                confirmed: false,
            },
        );
        // Back to the reported 5/100: written, not skipped.
        let back = plan(&s, 2, 5, 100, now).unwrap();
        assert_eq!(back.writes.len(), 1);
        assert_eq!(back.writes[0].payload[1..3], [5, 100]);
        // The pending values again: nothing to do.
        assert!(plan(&s, 2, 10, 90, now).unwrap().writes.is_empty());
        // Past the pending TTL the write may still be queued: back to the
        // reported values undoes it, and the same values are sent again.
        let late = now + PENDING_TTL;
        assert_eq!(plan(&s, 2, 5, 100, late).unwrap().writes.len(), 1);
        assert_eq!(plan(&s, 2, 10, 90, late).unwrap().writes.len(), 1);
    }

    #[test]
    fn refused_while_the_unit_is_offline() {
        let s = st();
        let late = Instant::now() + BusState::offline_after(7) + std::time::Duration::from_secs(1);
        assert!(plan(&s, 2, 10, 90, late).unwrap_err().contains("offline"));
    }

    #[test]
    fn legacy_boxes_log_the_command() {
        let mut s = st();
        s.legacy = true;
        let p = plan(&s, 2, 10, 90, Instant::now()).unwrap();
        assert!(p.log[0].contains("setZoneData?zone=2&maxDamper=90&minDamper=10"));
    }

    #[test]
    fn checks_ranges_zones_and_constant_zones() {
        let s = st();
        for (z, min, max, why) in [
            (0, 0, 100, "zone must be 1-3"),
            (4, 0, 100, "zone must be 1-3"),
            (2, 50, 40, "steps of 5"),
            (2, 0, 105, "steps of 5"),
            (2, 3, 100, "steps of 5"),
            (2, 0, 92, "steps of 5"),
            (3, 0, 45, "constant zone"),
        ] {
            let e = plan(&s, z, min, max, Instant::now()).unwrap_err();
            assert!(e.contains(why), "{z} {min} {max}: {e}");
        }
        // A constant zone's max may stay or go up; its min may change.
        assert!(plan(&s, 3, 10, 50, Instant::now()).is_ok());
        assert!(plan(&s, 3, 0, 70, Instant::now()).is_ok());
        // Without register 01 or the zone's 04: refused.
        let mut no04 = st();
        no04.registers
            .retain(|k, _| !(k.2 == ZoneConfig::REG && k.3 == 2));
        assert!(plan(&no04, 2, 0, 100, Instant::now())
            .unwrap_err()
            .contains("register 04"));
        let mut no01 = st();
        no01.registers.retain(|k, _| k.2 != ZoneInfo::REG);
        assert!(plan(&no01, 2, 0, 100, Instant::now())
            .unwrap_err()
            .contains("register 01"));
    }
}
