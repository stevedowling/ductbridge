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
  SystemData._(
    this.raw,
    this.name,
    this.aircon,
    this.scenes,
    this.editableScenes,
    this.monitors,
    this.myAppRev,
  );

  /// The whole reply, kept so pending changes can be overlaid on it.
  final Map<String, Object?> raw;
  final String name;
  final Aircon aircon;

  /// Scenes worth showing, in display order (see [_scenes]).
  final List<Scene> scenes;

  /// Scenes that can be edited: custom ones in `scenesOrder` order, then
  /// the built-ins MyWelcome, MyGoodbye, MyEco and MySunset (set up or not).
  final List<Scene> editableScenes;

  /// Events (`myMonitors`), in `monitorsOrder` order.
  final List<Monitor> monitors;

  /// `system.myAppRev`: the tablet app revision ductbridge reports to
  /// apps (not ductbridge's own version).
  final String? myAppRev;

  Monitor? monitor(String id) {
    for (final m in monitors) {
      if (m.id == id) return m;
    }
    return null;
  }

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
      _scenes(_map(json['myScenes']), editable: true),
      _monitors(_map(json['myMonitors'])),
      _str(system['myAppRev']),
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
    required this.uid,
    required this.cbFirmware,
    required this.unitType,
    required this.activation,
    required this.rfSysId,
    required this.zoneCount,
    required this.constantZones,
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

  /// The unit id (5 hex digits), as ductbridge reports it.
  final String uid;

  /// Control box firmware "major.minor", or null when not reported.
  final String? cbFirmware;

  /// `unitType`; null until the box reports it.
  final int? unitType;

  /// `activationCodeStatus`: "noCode" normally; null when not reported.
  final String? activation;

  /// The wireless System ID (`rfSysID`).
  final int? rfSysId;

  /// `noOfZones`.
  final int? zoneCount;

  /// The constant zones' numbers (`constant1`–`constant3`, the first
  /// `noOfConstants`), which keep air flowing through the unit.
  final List<int> constantZones;

  /// The mode that decides colour and wording: the real mode under MyAuto.
  Mode? get effectiveMode =>
      mode == Mode.myAuto ? (myAutoCurrentMode ?? Mode.auto) : mode;

  /// Whether ductbridge is choosing MyZone itself right now (MyAuto, or
  /// climate control while cooling or heating), so a pick would be undone.
  /// Neither runs while the unit is off or quiet night is running.
  bool get myZoneIsAutomatic =>
      on &&
      !quietNightRunning &&
      (mode == Mode.myAuto ||
          (climateControl == true && (mode == Mode.cool || mode == Mode.heat)));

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
      uid: _str(j['uid']) ?? '',
      // ductbridge sends 0.0 until the box has reported its firmware.
      cbFirmware: switch ((_int(j['cbFWRevMajor']), _int(j['cbFWRevMinor']))) {
        (0, 0) => null,
        (final int a, final int b) => '$a.$b',
        _ => null,
      },
      unitType: _int(j['unitType']),
      activation: _str(j['activationCodeStatus']),
      rfSysId: _int(j['rfSysID']),
      zoneCount: _int(j['noOfZones']),
      constantZones: [
        for (final k in [
          'constant1',
          'constant2',
          'constant3',
        ].take((_int(j['noOfConstants']) ?? 0).clamp(0, 3)))
          if ((_int(j[k]) ?? 0) > 0) _int(j[k])!,
      ],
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
    required this.rssi,
    required this.minDamper,
    required this.maxDamper,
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

  /// Non-zero when the zone reports a fault: bit 0 sensor clash, bit 1
  /// low battery (a silent sensor shows as low battery too).
  final int error;

  /// Wireless sensor signal strength (0 when none).
  final int rssi;

  /// Damper limits, % (installer settings).
  final int minDamper;
  final int maxDamper;

  bool get sensorClash => error & 1 != 0;
  bool get lowBattery => error & 2 != 0;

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
      rssi: _int(j['rssi']) ?? 0,
      minDamper: (_int(j['minDamper']) ?? 0).clamp(0, 100),
      maxDamper: (_int(j['maxDamper']) ?? 100).clamp(0, 100),
    );
  }
}

class Scene {
  const Scene({
    required this.id,
    required this.name,
    required this.builtIn,
    this.raw = const {},
  });

  final String id;
  final String name;

  /// The scene as ductbridge reported it.
  final Map<String, Object?> raw;

  /// `aircons.ac1`: `info` (state, mode, fan, setTemp, …) and `zones`.
  Map<String, Object?> get aircon =>
      _map(_map(raw['aircons'])?['ac1']) ?? const {};

  bool get timerEnabled => raw['timerEnabled'] == true;

  /// Minutes after midnight.
  int get startTime => (_int(raw['startTime']) ?? 0).clamp(0, 1439);
  int get activeDays => (_int(raw['activeDays']) ?? 0) & 0x7f;
  bool get stopEnabled => raw['airconStopTimeEnabled'] == true;
  int get stopTime => (_int(raw['airconStopTime']) ?? 0).clamp(0, 1439);

  /// One of ductbridge's built-in scenes (s0 undo, s1–s4).
  final bool builtIn;

  bool get isUndo => id == 's0';
}

const _builtIns = {'s0', 's1', 's2', 's3', 's4'};

/// Custom scenes in `scenesOrder` order, then built-ins that would change
/// the aircon (others do nothing in ductbridge), then undo if it exists.
/// With [editable]: every stored built-in s1–s4, and no undo.
List<Scene> _scenes(Map<String, Object?>? my, {bool editable = false}) {
  if (my == null) return const [];
  final scenes = _map(my['scenes']) ?? const {};
  final order = my['scenesOrder'];
  final out = <Scene>[];
  final seen = <String>{};
  Scene? make(String id, {required bool builtIn}) {
    final s = _map(scenes[id]);
    if (s == null) return null;
    return Scene(id: id, name: _str(s['name']) ?? id, builtIn: builtIn, raw: s);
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
    if (editable || (ac1 != null && ac1.isNotEmpty)) {
      final b = make(id, builtIn: true);
      if (b != null) out.add(b);
    }
  }
  if (editable) return out;
  final undo = make('s0', builtIn: true);
  if (undo != null) out.add(undo);
  return out;
}

/// Days of the week as `activeDays` bits: bit 0 = Sunday.
const weekdayLetters = ['S', 'M', 'T', 'W', 'T', 'F', 'S'];
const weekdayNames = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];

/// An event (MyPlace `myMonitors`): when a zone temperature crosses a
/// threshold inside its days and hours, apply aircon settings.
///
/// ductbridge only acts on the zone-temperature trigger and the aircon
/// action; others (from the official app) are kept in [raw] and shown as
/// such, and saving from this app never removes them.
class Monitor {
  Monitor._({
    required this.raw,
    required this.id,
    required this.name,
    required this.enabled,
    required this.summary,
    required this.activeDays,
    required this.startTime,
    required this.endTime,
    required this.zoneTemp,
    required this.threshold,
    required this.below,
    required this.airconAction,
    required this.action,
    required this.lastTriggered,
    required this.otherTriggers,
  });

  /// The event as ductbridge reported it.
  final Map<String, Object?> raw;
  final String id;
  final String name;
  final bool enabled;
  final String summary;

  /// Bit 0 = Sunday … bit 6 = Saturday.
  final int activeDays;

  /// Minutes after midnight; equal means all day.
  final int startTime;
  final int endTime;

  /// The zone-temperature trigger is on.
  final bool zoneTemp;
  final double threshold;

  /// Fire when a zone goes below [threshold] (else above).
  final bool below;

  /// The aircon action is on.
  final bool airconAction;

  /// `actions.aircons.ac1.info`: state, mode, fan, setTemp.
  final Map<String, Object?> action;

  /// When it last fired, if ever.
  final DateTime? lastTriggered;

  /// Other triggers or actions switched on (stored, never fired).
  final List<String> otherTriggers;

  bool get allDay => startTime == endTime;

  static Monitor? _parse(String id, Map<String, Object?>? j) {
    if (j == null) return null;
    final events = _map(j['events']) ?? const {};
    final actions = _map(j['actions']) ?? const {};
    final info =
        _map(_map(_map(actions['aircons'])?['ac1'])?['info']) ?? const {};
    final ts = _int(events['lastTriggeredTimestamp']);
    List<String> others(Map<String, Object?> m, String supported) => [
      for (final e in m.entries)
        if (e.key.endsWith('Enabled') && e.key != supported && e.value == true)
          e.key.substring(0, e.key.length - 'Enabled'.length),
    ];
    return Monitor._(
      raw: j,
      id: id,
      name: _str(j['name']) ?? id,
      enabled: j['monitorEnabled'] == true,
      summary: _str(j['monitorSummary']) ?? '',
      activeDays: (_int(j['activeDays']) ?? 0) & 0x7f,
      startTime: (_int(j['startTime']) ?? 0).clamp(0, 1439),
      endTime: (_int(j['endTime']) ?? 0).clamp(0, 1439),
      zoneTemp: events['zoneTempEnabled'] == true,
      threshold: _num(events['zoneTempThresholdValue']) ?? 26,
      below: events['zoneTempBelowThresholdSelected'] == true,
      airconAction: actions['airconsEnabled'] == true,
      action: info,
      lastTriggered: ts == null || ts <= 0
          ? null
          : DateTime.fromMillisecondsSinceEpoch(ts * 1000),
      otherTriggers: [
        ...others(events, 'zoneTempEnabled'),
        ...others(actions, 'airconsEnabled'),
      ],
    );
  }
}

/// Events in `monitorsOrder` order, then any not listed.
List<Monitor> _monitors(Map<String, Object?>? my) {
  if (my == null) return const [];
  final all = _map(my['monitors']) ?? const {};
  final order = my['monitorsOrder'];
  final ids = <String>[
    if (order is List) ...order.whereType<String>(),
    ...all.keys,
  ];
  final seen = <String>{};
  return [
    for (final id in ids)
      if (seen.add(id)) ?Monitor._parse(id, _map(all[id])),
  ];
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

/// What ductbridge says the system offers beyond `getSystemData`
/// (`GET /ductbridge/capabilities`, ductbridge 0.13). Older versions do not
/// answer it: [unknown] then keeps everything offered, as before.
class Capabilities {
  const Capabilities({required this.autoFan, required this.autoFanRefused});

  /// Before ductbridge answers (or when it cannot): as before 0.13.
  static const unknown = Capabilities(autoFan: true, autoFanRefused: false);

  /// The unit has its own automatic fan, so fan "auto" can be chosen.
  final bool autoFan;

  /// The control box refused the automatic fan although ductbridge's
  /// `auto_fan` setting says the unit has one.
  final bool autoFanRefused;

  static Capabilities parse(Object? json) {
    if (json is! Map) return unknown;
    return Capabilities(
      autoFan: json['autoFan'] != false,
      autoFanRefused: json['autoFanRefused'] == true,
    );
  }
}
