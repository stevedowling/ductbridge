import 'package:material_ui/material_ui.dart';

import '../model/system.dart';
import '../state/admin.dart';
import 'admin_widgets.dart';

/// Loads one section of ductbridge's settings (`/ductbridge/settings`),
/// lets [build] edit a copy, and saves it with `setSettings`.
abstract class _SectionState<T extends StatefulWidget> extends State<T> {
  DuctbridgeAdmin get admin;
  String get section;

  Map<String, Object?>? _saved;
  Map<String, Object?>? edit;
  String? _error;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    admin.addListener(_authChanged);
    _load();
  }

  @override
  void dispose() {
    admin.removeListener(_authChanged);
    super.dispose();
  }

  void _authChanged() {
    if (admin.ready && _saved == null && !_busy) _load();
  }

  Future<void> _load() async {
    if (!admin.ready) return;
    setState(() => _busy = true);
    try {
      final s = await admin.settings();
      final m = s[section];
      if (m is Map<String, Object?>) _use(m);
      _error = null;
    } on Object catch (e) {
      _error = '$e';
    }
    if (mounted) setState(() => _busy = false);
  }

  void _use(Map<String, Object?> m) {
    _saved = m;
    edit = _copy(m) as Map<String, Object?>;
  }

  bool get dirty => edit != null && !_equal(edit, _saved);

  void set(String key, Object? value) => setState(() => edit![key] = value);

  /// Saves [patch] (default: the edited section); ductbridge's error text
  /// on refusal.
  Future<void> save([Map<String, Object?>? patch]) async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      final s = await admin.setSettings({section: patch ?? edit});
      final m = s[section];
      if (m is Map<String, Object?>) _use(m);
      _error = null;
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(const SnackBar(content: Text('Saved')));
      }
    } on Object catch (e) {
      _error = '$e';
    }
    if (mounted) setState(() => _busy = false);
  }

  Widget form(BuildContext context);

  String get title;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: Text(title),
        actions: [
          TextButton(
            onPressed: dirty && !_busy ? save : null,
            child: const Text('Save'),
          ),
        ],
      ),
      body: AdminGate(
        admin: admin,
        child: edit == null
            ? Center(
                child: _error != null
                    ? Padding(
                        padding: const EdgeInsets.all(24),
                        child: Column(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            Text(_error!, textAlign: TextAlign.center),
                            const SizedBox(height: 16),
                            OutlinedButton(
                              onPressed: _load,
                              child: const Text('Try again'),
                            ),
                          ],
                        ),
                      )
                    : const CircularProgressIndicator(),
              )
            : ListView(
                padding: const EdgeInsets.only(bottom: 32),
                children: [
                  if (_error != null)
                    Padding(
                      padding: const EdgeInsets.fromLTRB(16, 16, 16, 0),
                      child: Text(
                        _error!,
                        style: TextStyle(
                          color: Theme.of(context).colorScheme.error,
                        ),
                      ),
                    ),
                  // Not editable while saving: the reply replaces the form.
                  IgnorePointer(
                    ignoring: _busy,
                    child: ExcludeFocus(excluding: _busy, child: form(context)),
                  ),
                ],
              ),
      ),
    );
  }
}

Object? _copy(Object? v) {
  if (v is Map) {
    return <String, Object?>{
      for (final e in v.entries) e.key as String: _copy(e.value),
    };
  }
  return v;
}

bool _equal(Object? a, Object? b) {
  if (a is Map && b is Map) {
    if (a.length != b.length) return false;
    return a.entries.every(
      (e) => b.containsKey(e.key) && _equal(e.value, b[e.key]),
    );
  }
  if (a is num && b is num) return a.toDouble() == b.toDouble();
  return a == b;
}

double _d(Object? v, double fallback) => v is num ? v.toDouble() : fallback;

/// A number with − and + buttons, kept within [min]–[max] in [step]s.
class NumberStepper extends StatelessWidget {
  const NumberStepper({
    super.key,
    required this.label,
    required this.value,
    required this.min,
    required this.max,
    required this.step,
    required this.onChanged,
    this.unit = '',
    this.help,
  });

  final String label;
  final double value;
  final double min;
  final double max;
  final double step;
  final String unit;
  final String? help;
  final ValueChanged<double>? onChanged;

  int get _decimals => step < 1 ? 1 : 0;

  void _by(int n) {
    final v = ((value / step).round() + n) * step;
    onChanged?.call(double.parse(v.clamp(min, max).toStringAsFixed(_decimals)));
  }

  @override
  Widget build(BuildContext context) {
    return ListTile(
      title: Text(label),
      subtitle: help == null ? null : Text(help!),
      trailing: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          IconButton(
            icon: const Icon(Icons.remove),
            tooltip: 'Less',
            onPressed: onChanged == null || value <= min ? null : () => _by(-1),
          ),
          SizedBox(
            width: 64,
            child: Text(
              '${value.toStringAsFixed(_decimals)}$unit',
              textAlign: TextAlign.center,
            ),
          ),
          IconButton(
            icon: const Icon(Icons.add),
            tooltip: 'More',
            onPressed: onChanged == null || value >= max ? null : () => _by(1),
          ),
        ],
      ),
    );
  }
}

/// Settings → Quiet night (MySleep$aver): ductbridge's night-time settings.
class QuietNightScreen extends StatefulWidget {
  const QuietNightScreen({super.key, required this.admin, required this.zones});

  final DuctbridgeAdmin admin;

  /// The system's zones (for per-room settings; sensor zones only).
  final List<Zone> zones;

  @override
  State<QuietNightScreen> createState() => _QuietNightState();
}

class _QuietNightState extends _SectionState<QuietNightScreen> {
  @override
  DuctbridgeAdmin get admin => widget.admin;
  @override
  String get section => 'mySleepSaver';
  @override
  String get title => 'Quiet night';

  Future<void> _time(String key) async {
    final cur = (edit![key] as String?) ?? '22:00';
    final parts = cur.split(':');
    final t = await showTimePicker(
      context: context,
      initialTime: TimeOfDay(
        hour: int.tryParse(parts.first) ?? 22,
        minute: int.tryParse(parts.last) ?? 0,
      ),
    );
    if (t == null) return;
    set(key, '${_two(t.hour)}:${_two(t.minute)}');
  }

  Map<String, Object?> get _rooms {
    final r = edit!['rooms'];
    return r is Map<String, Object?> ? r : <String, Object?>{};
  }

  void _room(int zone, String key, Object? value) {
    final rooms = _copy(_rooms) as Map<String, Object?>;
    final cur = (rooms['$zone'] as Map<String, Object?>?) ?? {};
    if (value == null) {
      cur.remove(key);
    } else {
      cur[key] = value;
    }
    if (cur.isEmpty || (cur.length == 1 && cur['ignore'] == false)) {
      rooms.remove('$zone');
    } else {
      rooms['$zone'] = cur;
    }
    set('rooms', rooms);
  }

  @override
  Widget form(BuildContext context) {
    final e = edit!;
    final coolEnough = _d(e['coolEnough'], 0.5);
    final tooWarm = _d(e['tooWarm'], 1.5);
    final text = Theme.of(context).textTheme;
    final sensorZones = widget.zones.where((z) => z.hasSensor).toList();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const Padding(
          padding: EdgeInsets.all(16),
          child: Text(
            'While quiet night is on and the unit is cooling, ductbridge '
            'switches to its night mode in this window once every room is '
            'cool enough, and cools again if a room gets too warm.',
          ),
        ),
        ListTile(
          title: const Text('Starts'),
          trailing: Text('${e['start']}'),
          onTap: () => _time('start'),
        ),
        ListTile(
          title: const Text('Ends'),
          trailing: Text('${e['end']}'),
          onTap: () => _time('end'),
        ),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
          child: SegmentedButton<String>(
            segments: const [
              ButtonSegment(value: 'vent', label: Text('Fan only')),
              ButtonSegment(value: 'lowFan', label: Text('Low fan')),
            ],
            selected: {e['nightMode'] == 'lowFan' ? 'lowFan' : 'vent'},
            onSelectionChanged: (s) => set('nightMode', s.first),
          ),
        ),
        NumberStepper(
          label: 'Cool enough',
          help: 'Start once every room is within this of its setpoint',
          value: coolEnough,
          min: 0,
          max: 5,
          step: 0.5,
          unit: ' °',
          onChanged: (v) => set('coolEnough', v),
        ),
        NumberStepper(
          label: 'Too warm',
          help: 'Cool again when a room is this far above its setpoint',
          value: tooWarm,
          min: 0.5,
          max: 5,
          step: 0.5,
          unit: ' °',
          onChanged: (v) => set('tooWarm', v),
        ),
        NumberStepper(
          label: 'Switch at most every',
          value: _d(e['minSwitchMinutes'], 20),
          min: 0,
          max: 240,
          step: 5,
          unit: ' min',
          onChanged: (v) => set('minSwitchMinutes', v.round()),
        ),
        if (sensorZones.isNotEmpty)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 24, 16, 0),
            child: Text('Rooms', style: text.titleSmall),
          ),
        for (final z in sensorZones) ..._roomTiles(z, coolEnough, tooWarm),
      ],
    );
  }

  List<Widget> _roomTiles(Zone z, double coolEnough, double tooWarm) {
    final r = (_rooms['${z.number}'] as Map<String, Object?>?) ?? const {};
    final ignore = r['ignore'] == true;
    final ce = r['coolEnough'];
    final tw = r['tooWarm'];
    return [
      SwitchListTile(
        title: Text(z.name),
        subtitle: Text(
          ignore
              ? 'Ignored at night'
              : 'Counted${ce == null && tw == null ? '' : ' (own margins)'}',
        ),
        value: !ignore,
        onChanged: (on) => _room(z.number, 'ignore', !on),
      ),
      if (!ignore) ...[
        NumberStepper(
          label: '   Cool enough',
          help: ce == null ? 'Default' : null,
          value: _d(ce, coolEnough),
          min: 0,
          max: 5,
          step: 0.5,
          unit: ' °',
          onChanged: (v) => _room(z.number, 'coolEnough', v),
        ),
        NumberStepper(
          label: '   Too warm',
          help: tw == null ? 'Default' : null,
          value: _d(tw, tooWarm),
          min: 0.5,
          max: 5,
          step: 0.5,
          unit: ' °',
          onChanged: (v) => _room(z.number, 'tooWarm', v),
        ),
        if (ce != null || tw != null)
          Align(
            alignment: Alignment.centerRight,
            child: TextButton(
              onPressed: () {
                _room(z.number, 'coolEnough', null);
                _room(z.number, 'tooWarm', null);
              },
              child: const Text('Use the defaults'),
            ),
          ),
      ],
    ];
  }
}

String _two(int n) => n.toString().padLeft(2, '0');

/// MyFan's defaults (ductbridge's `MyFanSettings::default`).
const smartFanDefaults = <String, Object?>{
  'band': 1.0,
  'minOpen': 30.0,
  'lowMax': 50.0,
  'mediumMax': 75.0,
  'hysteresis': 5.0,
  'worstHigh': 1.5,
  'worstMedium': 0.5,
  'weights': <String, Object?>{},
  'weightLowMax': 0.0,
  'weightMediumMax': 0.0,
  'weightByDamper': false,
};

/// Settings → Auto fan tuning (room-sensor fan, MyFan): how ductbridge picks the speed.
class SmartFanScreen extends StatefulWidget {
  const SmartFanScreen({super.key, required this.admin, this.zones = const []});

  final DuctbridgeAdmin admin;

  /// The system's zones (for room weights).
  final List<Zone> zones;

  @override
  State<SmartFanScreen> createState() => _SmartFanState();
}

class _SmartFanState extends _SectionState<SmartFanScreen> {
  @override
  DuctbridgeAdmin get admin => widget.admin;
  @override
  String get section => 'myFan';
  @override
  String get title => 'Auto fan tuning';

  NumberStepper _n(
    String key,
    String label,
    double min,
    double max,
    double step, {
    String unit = '',
    String? help,
  }) => NumberStepper(
    label: label,
    help: help,
    value: _d(edit![key], _d(smartFanDefaults[key], 0)),
    min: min,
    max: max,
    step: step,
    unit: unit,
    onChanged: (v) => set(key, v),
  );

  Map<String, Object?> get _weights {
    final w = edit!['weights'];
    return w is Map<String, Object?> ? w : <String, Object?>{};
  }

  void _weight(int zone, double? value) {
    final w = Map<String, Object?>.of(_weights);
    if (value == null) {
      w.remove('$zone');
    } else {
      w['$zone'] = value;
    }
    set('weights', w);
  }

  List<Widget> _roomWeights(BuildContext context) {
    final low = _d(edit!['weightLowMax'], 0);
    final medium = _d(edit!['weightMediumMax'], 0);
    return [
      Padding(
        padding: const EdgeInsets.fromLTRB(16, 24, 16, 0),
        child: Text(
          'Room weights',
          style: Theme.of(context).textTheme.titleSmall,
        ),
      ),
      const Padding(
        padding: EdgeInsets.all(16),
        child: Text(
          'Caps the speed by which rooms are open, so a small room on its own '
          'stays quiet. The open rooms\' weights are added up; both limits 0 '
          'means no cap.',
        ),
      ),
      NumberStepper(
        label: 'Low only up to',
        help: 'Total weight of the open rooms',
        value: low,
        min: 0,
        max: 1000,
        step: 5,
        onChanged: (v) {
          set('weightLowMax', v);
          if (v > medium) set('weightMediumMax', v);
        },
      ),
      NumberStepper(
        label: 'Medium at most up to',
        help: 'Above this, high is allowed',
        value: medium,
        min: 0,
        max: 1000,
        step: 5,
        onChanged: (v) {
          set('weightMediumMax', v);
          if (v < low) set('weightLowMax', v);
        },
      ),
      SwitchListTile(
        title: const Text('Count by damper'),
        subtitle: const Text(
          'A room without a sensor counts by its damper: at 50 % it counts '
          'half its weight',
        ),
        value: edit!['weightByDamper'] == true,
        onChanged: (v) => set('weightByDamper', v),
      ),
      for (final z in widget.zones)
        NumberStepper(
          label: z.name,
          help: _weights['${z.number}'] == null ? 'Default' : null,
          value: _d(_weights['${z.number}'], 100),
          min: 0,
          max: 100,
          step: 5,
          onChanged: (v) => _weight(z.number, v == 100 ? null : v),
        ),
    ];
  }

  @override
  Widget form(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const Padding(
          padding: EdgeInsets.all(16),
          child: Text(
            'With Auto fan set to room sensors, ductbridge averages how much '
            'air each open room wants and picks low, medium or high. A room '
            'far from its setpoint forces a higher speed.',
          ),
        ),
        _n(
          'band',
          'Full air at',
          0.1,
          10,
          0.1,
          unit: ' °',
          help: 'A room this far from its setpoint wants full air',
        ),
        _n(
          'minOpen',
          'Just past setpoint',
          0,
          100,
          5,
          unit: ' %',
          help: 'Air a room wants once just past its setpoint',
        ),
        _n('lowMax', 'Low up to', 0, 100, 5, unit: ' %'),
        _n('mediumMax', 'Medium up to', 0, 100, 5, unit: ' %'),
        _n(
          'hysteresis',
          'Margin',
          0,
          20,
          1,
          unit: ' %',
          help: 'Against switching back and forth',
        ),
        _n(
          'worstMedium',
          'At least medium when a room is off by',
          0,
          10,
          0.1,
          unit: ' °',
        ),
        _n('worstHigh', 'High when a room is off by', 0, 10, 0.1, unit: ' °'),
        // Room weights need ductbridge 0.14 (older ones refuse the keys).
        if (edit!.containsKey('weights')) ..._roomWeights(context),
        Padding(
          padding: const EdgeInsets.all(16),
          child: OutlinedButton(
            onPressed: () => save({
              for (final e in smartFanDefaults.entries)
                if (edit!.containsKey(e.key)) e.key: e.value,
            }),
            child: const Text('Reset to defaults'),
          ),
        ),
      ],
    );
  }
}
