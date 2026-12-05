/// The parts of ductbridge's `getSystemData` reply the app uses.
///
/// Parsing is tolerant: missing or mistyped fields fall back to safe
/// defaults, and features whose keys ductbridge leaves out (because they
/// are not offered on that system) come out as null so the UI hides them.
library;

/// The setpoint range ductbridge accepts (and the original app offered).
const double minSetTemp = 16;
const double maxSetTemp = 32;

/// Aircon modes as the API names them.
enum Mode {
  cool('cool'),
  heat('heat'),
  vent('vent'),
  dry('dry'),
  auto('auto'),
  myAuto('myauto');

  const Mode(this.wire);
  final String wire;

  static Mode? fromWire(Object? s) {
    for (final m in values) {
      if (m.wire == s) return m;
    }
    return null;
  }
}

/// Fan speeds as the API names them. [smart] is "autoAA", which ductbridge
/// runs itself (it picks low/medium/high from the zones' demand).
enum Fan {
  low('low'),
  medium('medium'),
  high('high'),
  auto('auto'),
  smart('autoAA');

  const Fan(this.wire);
  final String wire;

  static Fan? fromWire(Object? s) {
    for (final f in values) {
      if (f.wire == s) return f;
    }
    return null;
  }
}

class SystemData {
  SystemData._(this.raw, this.name, this.aircon, this.scenes);

  /// The whole reply, kept so pending changes can be overlaid on it.
  final Map<String, Object?> raw;
  final String name;
  final Aircon aircon;

  /// Scenes worth showing, in display order (see [_scenes]).
  final List<Scene> scenes;

  /// Null when [json] is not a ductbridge (or tablet) reply with an aircon.
  static SystemData? tryParse(Object? json) {
    if (json is! Map<String, Object?>) return null;
    final aircons = _map(json['aircons']);
    final ac1 = _map(aircons?['ac1']);
    if (ac1 == null) return null;
    final aircon = Aircon._parse(ac1);
    if (aircon == null) return null;
    final system = _map(json['system']) ?? const {};
    return SystemData._(
      json,
      _str(system['name']) ?? 'ductbridge',
      aircon,
      _scenes(_map(json['myScenes'])),
    );
  }

  /// This reply with [patch] (shaped like a `setAircon` body for `ac1`:
  /// `{"info": {...}, "zones": {"z01": {...}}}`) merged into `ac1`.
  SystemData withAirconPatch(Map<String, Object?> patch) {
    if (patch.isEmpty) return this;
    final copy = _deepCopy(raw) as Map<String, Object?>;
    final ac1 =
        (copy['aircons'] as Map<String, Object?>)['ac1']
            as Map<String, Object?>;
    _deepMerge(ac1, patch);
    return tryParse(copy) ?? this;
  }
}

class Aircon {
  Aircon._(this.info, this.zones);

  final AirconInfo info;

  /// Zones in number order.
  final List<Zone> zones;

  Zone? zone(int number) {
    for (final z in zones) {
      if (z.number == number) return z;
    }
    return null;
  }

  static Aircon? _parse(Map<String, Object?> j) {
    final info = _map(j['info']);
    if (info == null) return null;
    final zones = <Zone>[];
    final zj = _map(j['zones']) ?? const {};
    for (final e in zj.entries) {
      final z = Zone._parse(e.key, _map(e.value));
      if (z != null) zones.add(z);
    }
    zones.sort((a, b) => a.number.compareTo(b.number));
    return Aircon._(AirconInfo._parse(info), zones);
  }
}

class AirconInfo {
  AirconInfo._({
    required this.name,
    required this.on,
    required this.mode,
    required this.fan,
    required this.setTemp,
    required this.myZone,
    required this.freshAir,
    required this.countDownToOn,
    required this.countDownToOff,
    required this.filterClean,
    required this.errorCode,
    required this.climateControl,
    required this.myAuto,
    required this.myAutoCoolTarget,
    required this.myAutoHeatTarget,
    required this.myAutoCurrentMode,
    required this.quietNight,
    required this.quietNightRunning,
    required this.smartFanEnabled,
  });

  final String name;
  final bool on;

  /// Null for a mode this app does not know (shown as such, not guessed).
  final Mode? mode;
  final Fan? fan;
  final double setTemp;

  /// The zone whose sensor drives the unit; 0 for none.
  final int myZone;

  /// Null when the system has no fresh air; else whether it is on.
  final bool? freshAir;

  /// Minutes until the unit turns on / off; 0 when not set.
  final int countDownToOn;
  final int countDownToOff;

  /// The control box asks for the filter to be cleaned.
  final bool filterClean;

  /// The unit's error code, empty when there is none.
  final String errorCode;

  /// Feature switches; null when ductbridge does not offer the feature.
  final bool? climateControl;
  final bool? myAuto;
  final double? myAutoCoolTarget;
  final double? myAutoHeatTarget;

  /// Cool or heat while MyAuto runs.
  final Mode? myAutoCurrentMode;
  final bool? quietNight;
  final bool quietNightRunning;

  /// Whether the "smart" fan (autoAA) is switched on in the options, so it
  /// can be selected. Null when not reported.
  final bool? smartFanEnabled;

  /// The mode that decides colour and wording: the real mode under MyAuto.
  Mode? get effectiveMode =>
      mode == Mode.myAuto ? (myAutoCurrentMode ?? Mode.auto) : mode;

  static AirconInfo _parse(Map<String, Object?> j) {
    final fresh = _str(j['freshAirStatus']);
    return AirconInfo._(
      name: _str(j['name']) ?? 'Aircon',
      on: j['state'] == 'on',
      mode: Mode.fromWire(j['mode']),
      fan: Fan.fromWire(j['fan']),
      setTemp: _num(j['setTemp']) ?? 24,
      myZone: _int(j['myZone']) ?? 0,
      freshAir: fresh == null || fresh == 'none' ? null : fresh == 'on',
      countDownToOn: _int(j['countDownToOn']) ?? 0,
      countDownToOff: _int(j['countDownToOff']) ?? 0,
      filterClean: (_int(j['filterCleanStatus']) ?? 0) != 0,
      errorCode: _str(j['airconErrorCode'])?.trim() ?? '',
      climateControl: _bool(j['climateControlModeEnabled']),
      myAuto: _bool(j['myAutoModeEnabled']),
      myAutoCoolTarget: _num(j['myAutoCoolTargetTemp']),
      myAutoHeatTarget: _num(j['myAutoHeatTargetTemp']),
      myAutoCurrentMode: Mode.fromWire(j['myAutoModeCurrentSetMode']),
      quietNight: _bool(j['quietNightModeEnabled']),
      quietNightRunning: j['quietNightModeIsRunning'] == true,
      smartFanEnabled: _bool(j['aaAutoFanModeEnabled']),
    );
  }
}

class Zone {
  Zone._({
    required this.key,
    required this.number,
    required this.name,
    required this.open,
    required this.percent,
    required this.setTemp,
    required this.measuredTemp,
    required this.hasSensor,
    required this.error,
  });

  /// "z01".."z10", as `setAircon` wants it.
  final String key;
  final int number;
  final String name;
  final bool open;

  /// Damper opening for zones without a sensor.
  final int percent;
  final double setTemp;
  final double measuredTemp;

  /// Zones with a sensor are controlled by temperature, others by percent.
  final bool hasSensor;

  /// Non-zero when the zone reports a fault (e.g. sensor battery).
  final int error;

  static final _key = RegExp(r'^z(0[1-9]|10)$');

  static Zone? _parse(String key, Map<String, Object?>? j) {
    if (j == null || !_key.hasMatch(key)) return null;
    final number = int.parse(key.substring(1));
    return Zone._(
      key: key,
      number: number,
      name: _str(j['name']) ?? 'Zone $number',
      open: j['state'] == 'open',
      percent: (_int(j['value']) ?? 0).clamp(0, 100),
      setTemp: _num(j['setTemp']) ?? 24,
      measuredTemp: _num(j['measuredTemp']) ?? 0,
      hasSensor: (_int(j['type']) ?? 0) > 0,
      error: _int(j['error']) ?? 0,
    );
  }
}

class Scene {
  const Scene({required this.id, required this.name, required this.builtIn});

  final String id;
  final String name;

  /// One of ductbridge's built-in scenes (s0 undo, s1–s4).
  final bool builtIn;

  bool get isUndo => id == 's0';
}

const _builtIns = {'s0', 's1', 's2', 's3', 's4'};

/// Custom scenes in `scenesOrder` order, then built-ins that would change
/// the aircon (others do nothing in ductbridge), then undo if it exists.
List<Scene> _scenes(Map<String, Object?>? my) {
  if (my == null) return const [];
  final scenes = _map(my['scenes']) ?? const {};
  final order = my['scenesOrder'];
  final out = <Scene>[];
  final seen = <String>{};
  Scene? make(String id, {required bool builtIn}) {
    final s = _map(scenes[id]);
    if (s == null) return null;
    return Scene(id: id, name: _str(s['name']) ?? id, builtIn: builtIn);
  }

  if (order is List) {
    for (final id in order.whereType<String>()) {
      if (_builtIns.contains(id) || !seen.add(id)) continue;
      final s = make(id, builtIn: false);
      if (s != null) out.add(s);
    }
  }
  for (final id in ['s1', 's2', 's3', 's4']) {
    final s = _map(scenes[id]);
    final ac1 = _map(_map(s?['aircons'])?['ac1']);
    if (ac1 != null && ac1.isNotEmpty) out.add(make(id, builtIn: true)!);
  }
  final undo = make('s0', builtIn: true);
  if (undo != null) out.add(undo);
  return out;
}

Map<String, Object?>? _map(Object? v) => v is Map<String, Object?> ? v : null;

String? _str(Object? v) => v is String ? v : null;

bool? _bool(Object? v) => v is bool ? v : null;

double? _num(Object? v) {
  if (v is num && v.isFinite) return v.toDouble();
  return null;
}

int? _int(Object? v) {
  if (v is int) return v;
  if (v is double && v.isFinite && v == v.roundToDouble()) return v.toInt();
  if (v is String) return int.tryParse(v);
  return null;
}

Object? _deepCopy(Object? v) {
  if (v is Map) {
    return <String, Object?>{
      for (final e in v.entries) e.key as String: _deepCopy(e.value),
    };
  }
  if (v is List) return [for (final x in v) _deepCopy(x)];
  return v;
}

void _deepMerge(Map<String, Object?> into, Map<String, Object?> patch) {
  for (final e in patch.entries) {
    final cur = into[e.key];
    final val = e.value;
    if (cur is Map<String, Object?> && val is Map<String, Object?>) {
      _deepMerge(cur, val);
    } else {
      into[e.key] = _deepCopy(val);
    }
  }
}
