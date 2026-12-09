//! Typed views of the registers we need for aircon control.
//!
//! Field layouts follow the aa_interop spec (`04-registers.md`) register
//! tables. A few of the spec's worked examples disagree with its tables;
//! the tables win.

use crate::record::{Record, DEST_CB, UNIT_AIRCON_RF};

/// Setpoint limits for writes (16–32 °C, the usual thermostat range).
pub const MIN_SET_TEMP: f32 = 16.0;
pub const MAX_SET_TEMP: f32 = 32.0;
pub const MAX_ZONES: u8 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Cool = 1,
    Heat = 2,
    Vent = 3,
    Auto = 4,
    Dry = 5,
}

impl Mode {
    /// Decode as the original tablet does: 1 cool, 2 heat, 3 vent, 5 dry,
    /// anything else auto.
    pub fn from_wire(v: u8) -> Mode {
        match v {
            1 => Mode::Cool,
            2 => Mode::Heat,
            3 => Mode::Vent,
            5 => Mode::Dry,
            _ => Mode::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fan {
    Off = 0,
    Low = 1,
    Medium = 2,
    High = 3,
    Auto = 4,
    AutoAA = 5,
}

impl Fan {
    pub fn from_wire(v: u8) -> Option<Fan> {
        Some(match v {
            0 => Fan::Off,
            1 => Fan::Low,
            2 => Fan::Medium,
            3 => Fan::High,
            4 => Fan::Auto,
            5 => Fan::AutoAA,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegError {
    WrongRegister { expected: u8, got: u8 },
    OutOfRange(&'static str),
}

fn check(r: &Record, reg: u8) -> Result<(), RegError> {
    if r.register == reg {
        Ok(())
    } else {
        Err(RegError::WrongRegister {
            expected: reg,
            got: r.register,
        })
    }
}

fn temp_to_wire(t: f32) -> Result<u8, RegError> {
    if !(MIN_SET_TEMP..=MAX_SET_TEMP).contains(&t) {
        return Err(RegError::OutOfRange("set temperature"));
    }
    Ok((t * 2.0).round() as u8)
}

/// Register 05: system status (JZ5 write / JZ15 read).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SystemStatus {
    pub on: bool,
    pub mode: Mode,
    pub fan: Fan,
    pub set_temp: f32,
    /// 0 = MyZone disabled.
    pub my_zone: u8,
    pub fresh_air: u8,
    pub rf_sys_id: u8,
}

impl SystemStatus {
    pub const REG: u8 = 0x05;

    /// Validated against the spec's ranges.
    pub fn decode(r: &Record) -> Result<Self, RegError> {
        check(r, Self::REG)?;
        let p = r.payload;
        if p[0] > 1 {
            return Err(RegError::OutOfRange("system on"));
        }
        // Unknown mode codes are not an error: they decode as auto.
        let fan = Fan::from_wire(p[2]).ok_or(RegError::OutOfRange("fan"))?;
        if p[3] > 80 {
            return Err(RegError::OutOfRange("set temperature"));
        }
        if p[4] > MAX_ZONES {
            return Err(RegError::OutOfRange("my zone"));
        }
        if p[5] > 2 {
            return Err(RegError::OutOfRange("fresh air"));
        }
        if p[6] > 16 {
            return Err(RegError::OutOfRange("rf system id"));
        }
        Ok(SystemStatus {
            on: p[0] == 1,
            mode: Mode::from_wire(p[1]),
            fan,
            set_temp: p[3] as f32 / 2.0,
            my_zone: p[4],
            fresh_air: p[5],
            rf_sys_id: p[6],
        })
    }

    /// Build a write record to the control box. Fails on an out-of-range setpoint.
    pub fn encode_write(&self, unit_type: u8, uid: u32) -> Result<Record, RegError> {
        if self.my_zone > MAX_ZONES {
            return Err(RegError::OutOfRange("my zone"));
        }
        Ok(Record {
            unit_type,
            dest: DEST_CB,
            uid,
            register: Self::REG,
            payload: [
                self.on as u8,
                self.mode as u8,
                self.fan as u8,
                temp_to_wire(self.set_temp)?,
                self.my_zone,
                self.fresh_air,
                self.rf_sys_id,
            ],
        })
    }
}

/// Register 03: zone state (JZ11).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZoneState {
    pub zone: u8,
    pub open: bool,
    /// Damper opening, 0–100 %.
    pub percent: u8,
    pub sensor_type: u8,
    pub set_temp: f32,
    /// None until a sensor is attached and reporting; a 0.0 reading counts
    /// as none.
    pub measured_temp: Option<f32>,
}

impl ZoneState {
    pub const REG: u8 = 0x03;

    pub fn decode(r: &Record) -> Result<Self, RegError> {
        check(r, Self::REG)?;
        let p = r.payload;
        if !(1..=MAX_ZONES).contains(&p[0]) {
            return Err(RegError::OutOfRange("zone number"));
        }
        let percent = p[1] & 0x7F;
        if percent > 100 {
            return Err(RegError::OutOfRange("damper percent"));
        }
        if p[2] > 4 {
            return Err(RegError::OutOfRange("sensor type"));
        }
        if p[3] > 80 {
            return Err(RegError::OutOfRange("set temperature"));
        }
        if p[5] > 9 {
            return Err(RegError::OutOfRange("measured decimal"));
        }
        // A sensor that has not sent a reading yet reports 0.0 (spec 8.4).
        let measured_temp = if p[4] == 0 && p[5] == 0 {
            None
        } else {
            Some(p[4] as f32 + p[5] as f32 / 10.0)
        };
        Ok(ZoneState {
            zone: p[0],
            open: p[1] & 0x80 != 0,
            percent,
            sensor_type: p[2],
            set_temp: p[3] as f32 / 2.0,
            measured_temp,
        })
    }

    /// Build a zone write. Sensor type and measured temperature are sent as
    /// zero; the control box fills them in.
    pub fn encode_write(&self, unit_type: u8, uid: u32) -> Result<Record, RegError> {
        if !(1..=MAX_ZONES).contains(&self.zone) {
            return Err(RegError::OutOfRange("zone number"));
        }
        if self.percent > 100 {
            return Err(RegError::OutOfRange("damper percent"));
        }
        Ok(Record {
            unit_type,
            dest: DEST_CB,
            uid,
            register: Self::REG,
            payload: [
                self.zone,
                (self.open as u8) << 7 | self.percent,
                0,
                temp_to_wire(self.set_temp)?,
                0,
                0,
                0,
            ],
        })
    }
}

/// Register 04: per-zone configuration (JZ13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZoneConfig {
    pub zone: u8,
    pub min_damper: u8,
    pub max_damper: u8,
    pub motion: u8,
    pub motion_config: u8,
    /// Bit flags: 0 sensor clash, 1 low battery, 2 motion/other clash.
    pub error: u8,
    pub rssi: u8,
}

impl ZoneConfig {
    pub const REG: u8 = 0x04;

    pub fn decode(r: &Record) -> Result<Self, RegError> {
        check(r, Self::REG)?;
        let p = r.payload;
        if !(1..=MAX_ZONES).contains(&p[0]) {
            return Err(RegError::OutOfRange("zone number"));
        }
        if p[3] > 22 {
            return Err(RegError::OutOfRange("motion status"));
        }
        if p[4] > 2 {
            return Err(RegError::OutOfRange("motion config"));
        }
        Ok(ZoneConfig {
            zone: p[0],
            min_damper: p[1],
            max_damper: p[2],
            motion: p[3],
            motion_config: p[4],
            error: p[5],
            rssi: p[6],
        })
    }
}

/// Most constant zones a system has (register 01 byte 2 is 0–3).
pub const MAX_CONSTANT_ZONES: u8 = 3;

/// Register 01: zone configuration (JZ7 read).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZoneInfo {
    pub zones: u8,
    pub constant_count: u8,
    pub constant_zones: [u8; 3],
    pub filter_clean: bool,
}

impl ZoneInfo {
    pub const REG: u8 = 0x01;

    pub fn decode(r: &Record) -> Result<Self, RegError> {
        check(r, Self::REG)?;
        let p = r.payload;
        if p[1] > MAX_ZONES {
            return Err(RegError::OutOfRange("number of zones"));
        }
        Ok(ZoneInfo {
            zones: p[1],
            // Capped rather than rejected: without register 01 the API
            // answers 503, so one odd byte must not take the system offline.
            constant_count: p[2].min(MAX_CONSTANT_ZONES),
            constant_zones: [p[3], p[4], p[5]],
            filter_clean: p[6] == 1,
        })
    }
}

/// Header byte of a register 01 write from the tablet (aa_interop
/// `04-registers.md`: `0x11` tablet → box, `0x20` box → tablet).
pub const ZONE_INFO_WRITE_HEADER: u8 = 0x11;

/// Filter reset: register 01 written back with the box's own zone
/// configuration (bytes 1–5 echoed from `current`, its latest register 01)
/// and byte 6 = 0 ("filter cleaned"). Same unit type and id as `current`.
/// Untested on hardware.
pub fn filter_reset(current: &Record) -> Result<Record, String> {
    ZoneInfo::decode(current).map_err(|e| format!("register 01 from the box is invalid: {e:?}"))?;
    let p = current.payload;
    Ok(Record {
        unit_type: current.unit_type,
        dest: DEST_CB,
        uid: current.uid,
        register: ZoneInfo::REG,
        payload: [ZONE_INFO_WRITE_HEADER, p[1], p[2], p[3], p[4], p[5], 0],
    })
}

/// Damper limits: register 04 with byte 0 the zone, bytes 1–2 `min`/`max`,
/// byte 4 the motion config echoed from `current` (the box's latest 04 for
/// the zone; aa_interop `04-registers.md`) and bytes 3, 5, 6 zero: the
/// readings (motion state, error flags, RF strength) are never echoed.
/// Same unit type and id as `current`. Untested on hardware. Range checks
/// are the caller's ([`crate::dampers`]).
pub fn damper_limits(current: &Record, min: u8, max: u8) -> Result<Record, String> {
    let c = ZoneConfig::decode(current)
        .map_err(|e| format!("register 04 from the box is invalid: {e:?}"))?;
    let payload = [c.zone, min, max, 0, c.motion_config, 0, 0];
    Ok(Record {
        unit_type: current.unit_type,
        dest: DEST_CB,
        uid: current.uid,
        register: ZoneConfig::REG,
        payload,
    })
}

/// Register 06 from the box: firmware announcement (JZ17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Firmware {
    pub major: u8,
    pub minor: u8,
    pub cb_type: u8,
    pub rf_major: u8,
}

impl Firmware {
    pub const REG: u8 = 0x06;

    pub fn decode(r: &Record) -> Result<Self, RegError> {
        check(r, Self::REG)?;
        let p = r.payload;
        Ok(Firmware {
            major: p[0],
            minor: p[1],
            cb_type: p[2],
            rf_major: p[3],
        })
    }
}

/// Register 08: aircon error code (JZ22), up to 5 ASCII characters.
pub fn decode_error(r: &Record) -> Result<String, RegError> {
    check(r, 0x08)?;
    Ok(r.payload[..5]
        .iter()
        .filter(|b| b.is_ascii_graphic())
        .map(|&b| b as char)
        .collect())
}

/// Register 06 write: request a register flush. `uid` 0 = all units.
pub fn flush(unit_type: u8, uid: u32) -> Record {
    Record {
        unit_type,
        dest: DEST_CB,
        uid,
        register: 0x06,
        payload: [0; 7],
    }
}

/// The second half of the startup dump request (aa_interop `03-session.md`
/// 3.3): a flush for unit type 08 plus a register 02 record with `0x36`.
/// A MyAir5 box answered only this with its full register set (cb-daemon);
/// the 07 global flush alone returned nothing there.
pub fn dump_request() -> [Record; 2] {
    let mut info = flush(UNIT_AIRCON_RF, 0);
    info.register = 0x02;
    info.payload[0] = 0x36;
    [flush(UNIT_AIRCON_RF, 0), info]
}

/// Register 07 write: mandatory reply to a firmware announcement. Echoes the
/// announcing unit's type and id.
pub fn firmware_ack(announcement: &Record) -> Record {
    Record {
        unit_type: announcement.unit_type,
        dest: DEST_CB,
        uid: announcement.uid,
        register: 0x07,
        payload: [0; 7],
    }
}

/// Register 12 from the box: a wireless sensor asks to pair (aa_interop
/// `04-registers.md` and `07-flows.md`): sensor uid (bytes 0–2), info byte
/// (bit 6 = pair button pressed), sensor major revision (byte 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensorPairing {
    /// 24-bit sensor uid.
    pub sensor: u32,
    pub info: u8,
    pub major_rev: u8,
}

impl SensorPairing {
    pub const REG: u8 = 0x12;
    /// Info byte bit: the sensor's pair button was pressed.
    pub const PAIR_BIT: u8 = 0x40;

    pub fn decode(r: &Record) -> Option<SensorPairing> {
        if r.register != Self::REG || r.dest == DEST_CB {
            return None;
        }
        let p = r.payload;
        Some(SensorPairing {
            sensor: u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2]),
            info: p[3],
            major_rev: p[4],
        })
    }

    /// A pairing request the tablet acts on: pair bit set, uid not zero
    /// (the original tablet ignores a zero uid).
    pub fn is_request(&self) -> bool {
        self.info & Self::PAIR_BIT != 0 && self.sensor != 0
    }
}

/// Register 12 write: attach sensor `sensor` (24-bit, never 0) to `zone`,
/// with the unit's own type and id.
pub fn sensor_attach(unit_type: u8, uid: u32, sensor: u32, zone: u8) -> Record {
    debug_assert!(sensor != 0 && sensor <= 0xff_ffff);
    Record {
        unit_type,
        dest: DEST_CB,
        uid,
        register: SensorPairing::REG,
        payload: [
            (sensor >> 16) as u8,
            (sensor >> 8) as u8,
            sensor as u8,
            zone,
            0,
            0,
            0,
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::UNIT_AIRCON;

    #[test]
    fn filter_reset_echoes_the_zone_configuration() {
        // 4 zones, 2 constant zones (3 and 4), filter clean wanted.
        let wired = Record::parse("0703abcde0120040203040001").unwrap();
        assert_eq!(
            filter_reset(&wired).unwrap().to_string(),
            "0701abcde0111040203040000"
        );
        // RF/split unit: unit type 08 echoed.
        let rf = Record::parse("0803abcde0120030100000001").unwrap();
        assert_eq!(
            filter_reset(&rf).unwrap().to_string(),
            "0801abcde0111030100000000"
        );
        // Not register 01, or a zone count the box cannot have: refused.
        assert!(filter_reset(&Record::parse("0703abcde0501010330000100").unwrap()).is_err());
        assert!(filter_reset(&Record::parse("0703abcde01200b0000000001").unwrap()).is_err());
    }

    #[test]
    fn damper_limits_echo_the_zone_configuration() {
        // Zone 2: min 5, max 100, motion 2, config 1, error 0, RSSI 0x50.
        // Only the motion config is echoed; the readings are zero.
        let cur = Record::parse("0703abcde0402056402010050").unwrap();
        assert_eq!(
            damper_limits(&cur, 10, 90).unwrap().to_string(),
            "0701abcde04020a5a00010000"
        );
        // Clash + low battery, RSSI 0x7f, motion config 2: flags not echoed.
        let flags = Record::parse("0703abcde040205640202037f").unwrap();
        assert_eq!(
            damper_limits(&flags, 0, 100).unwrap().to_string(),
            "0701abcde0402006400020000"
        );
        let rf = Record::parse("0803abcde0402056402010050").unwrap();
        assert!(damper_limits(&rf, 0, 100)
            .unwrap()
            .to_string()
            .starts_with("0801abcde"));
        // Not register 04, or a zone the box cannot have: refused.
        assert!(
            damper_limits(&Record::parse("0703abcde0120040203040001").unwrap(), 0, 100).is_err()
        );
        assert!(
            damper_limits(&Record::parse("0703abcde040b056402010050").unwrap(), 0, 100).is_err()
        );
    }

    #[test]
    fn sensor_pairing_matches_the_spec_example() {
        // aa_interop 07-flows.md / 08-examples.md: sensor 01613d asks to
        // pair; the tablet attaches it to zone 1.
        let r = Record::parse("0703abcde1201613d400e0000").unwrap();
        let p = SensorPairing::decode(&r).unwrap();
        assert_eq!((p.sensor, p.info, p.major_rev), (0x01613d, 0x40, 0x0e));
        assert!(p.is_request());
        assert_eq!(
            sensor_attach(0x07, 0xabcde, p.sensor, 1).to_string(),
            "0701abcde1201613d01000000"
        );
        assert_eq!(
            sensor_attach(0x08, 0xabcde, p.sensor, 3).to_string(),
            "0801abcde1201613d03000000"
        );
        // No pair bit, or uid 000000: not a request.
        let no_bit = Record::parse("0703abcde1201613d000e0000").unwrap();
        assert!(!SensorPairing::decode(&no_bit).unwrap().is_request());
        let zero = Record::parse("0703abcde1200000040000000").unwrap();
        assert!(!SensorPairing::decode(&zero).unwrap().is_request());
        // Our own write (dest 01) and other registers are not decoded.
        let w = Record::parse("0701abcde1201613d01000000").unwrap();
        assert_eq!(SensorPairing::decode(&w), None);
        let other = Record::parse("0703abcde0501010330000100").unwrap();
        assert_eq!(SensorPairing::decode(&other), None);
    }

    fn rec(s: &str) -> Record {
        Record::parse(s).unwrap()
    }

    #[test]
    fn zone_info_caps_the_constant_zone_count() {
        let i = ZoneInfo::decode(&rec("0703abcde0120080101000000")).unwrap();
        assert_eq!((i.zones, i.constant_count), (8, 1));
        let i = ZoneInfo::decode(&rec("0703abcde0120020300000000")).unwrap();
        assert_eq!(i.constant_count, 3);
        // Out of range (spec: 0–3): capped, and the record is still accepted.
        let i = ZoneInfo::decode(&rec("0703abcde01200207000000ff")).unwrap();
        assert_eq!(i.constant_count, MAX_CONSTANT_ZONES);
    }

    #[test]
    fn system_status_decode() {
        let s = SystemStatus::decode(&rec("0703abcde0501010330000100")).unwrap();
        assert!(s.on);
        assert_eq!(s.mode, Mode::Cool);
        assert_eq!(s.fan, Fan::High);
        assert_eq!(s.set_temp, 24.0);
        assert_eq!(s.my_zone, 0);
    }

    #[test]
    fn system_status_rejects_out_of_range() {
        assert!(SystemStatus::decode(&rec("0703abcde0502010330000100")).is_err()); // on=2
        assert!(SystemStatus::decode(&rec("0703abcde0501010351000100")).is_err()); // 0x51 = 40.5 °C
        assert!(SystemStatus::decode(&rec("0703abcde0501010330000111")).is_err());
        let s = SystemStatus::decode(&rec("0703abcde0501060330000100")).unwrap(); // mode 6
        assert_eq!(s.mode, Mode::Auto);
        // rf id 17
    }

    #[test]
    fn system_status_write_round_trip() {
        let s = SystemStatus {
            on: true,
            mode: Mode::Heat,
            fan: Fan::Auto,
            set_temp: 22.5,
            my_zone: 3,
            fresh_air: 0,
            rf_sys_id: 0,
        };
        let r = s.encode_write(UNIT_AIRCON, 0xabcde).unwrap();
        assert_eq!(
            r.to_string(),
            "0701abcde05010204 2d03 0000".replace(' ', "")
        );
        assert_eq!(SystemStatus::decode(&r).unwrap(), s);
    }

    #[test]
    fn setpoint_limits() {
        let mut s = SystemStatus::decode(&rec("0703abcde0501010330000100")).unwrap();
        s.set_temp = 35.0;
        assert_eq!(
            s.encode_write(UNIT_AIRCON, 1),
            Err(RegError::OutOfRange("set temperature"))
        );
        s.set_temp = 15.5;
        assert!(s.encode_write(UNIT_AIRCON, 1).is_err());
    }

    #[test]
    fn zone_state() {
        let z = ZoneState::decode(&rec("0703abcde0301e40030000000")).unwrap();
        assert_eq!(
            (z.zone, z.open, z.percent, z.set_temp, z.measured_temp),
            (1, true, 100, 24.0, None)
        );

        let z = ZoneState::decode(&rec("0703abcde0302640130140500")).unwrap();
        assert_eq!((z.zone, z.open, z.percent), (2, false, 100));
        assert_eq!(z.measured_temp, Some(20.5));

        let w = ZoneState {
            zone: 1,
            open: true,
            percent: 100,
            sensor_type: 1,
            set_temp: 24.0,
            measured_temp: Some(20.5),
        };
        assert_eq!(
            w.encode_write(UNIT_AIRCON, 0xabcde).unwrap().to_string(),
            "0701abcde0301e40030000000"
        );
    }

    #[test]
    fn zone_config() {
        let z = ZoneConfig::decode(&rec("0703abcde0402056402010050")).unwrap();
        assert_eq!(
            (
                z.zone,
                z.min_damper,
                z.max_damper,
                z.motion,
                z.motion_config,
                z.error,
                z.rssi
            ),
            (2, 5, 100, 2, 1, 0, 0x50)
        );
        assert!(ZoneConfig::decode(&rec("0703abcde040b056402010050")).is_err()); // zone 11
        assert!(ZoneConfig::decode(&rec("0703abcde0402056417010050")).is_err()); // motion 23
        assert!(ZoneConfig::decode(&rec("0703abcde0402056402030050")).is_err());
        // config 3
    }

    #[test]
    fn a_sensor_zone_reporting_zero_has_no_reading() {
        // aa_interop 08-examples.md 8.4: "RF sensor (01), no temp yet".
        let z = ZoneState::decode(&rec("0703abcde0301e40130000000")).unwrap();
        assert_eq!(z.sensor_type, 1);
        assert_eq!(z.measured_temp, None);
        let z = ZoneState::decode(&rec("0703abcde0301e40130000100")).unwrap();
        assert_eq!(z.measured_temp, Some(0.1));
    }

    #[test]
    fn zone_state_rejects() {
        assert!(ZoneState::decode(&rec("0703abcde030be40030000000")).is_err()); // zone 11
        assert!(ZoneState::decode(&rec("0703abcde0301e60030000000")).is_err()); // 0x60 = 96? no: 0xe6&0x7f=102
    }

    #[test]
    fn firmware_ack_echoes_unit() {
        let ann = rec("0803abcde0602030100000000");
        assert_eq!(firmware_ack(&ann).to_string(), "0801abcde0700000000000000");
        assert_eq!(
            flush(UNIT_AIRCON, 0).to_string(),
            "0701000000600000000000000"
        );
    }

    #[test]
    fn dump_request_matches_the_spec_token() {
        let [a, b] = dump_request();
        assert_eq!(
            format!("{a} {b}"),
            "0801000000600000000000000 0801000000236000000000000"
        );
    }

    #[test]
    fn error_code() {
        assert_eq!(
            decode_error(&rec("0703abcde0841413400000000")).unwrap(),
            "AA4"
        );
    }
}
