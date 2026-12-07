import 'package:material_ui/material_ui.dart';

import '../model/system.dart';
import '../state/admin.dart';
import '../state/controller.dart';
import 'admin_widgets.dart';

/// Signal strength bar scale: RF strength as the box reports it (the real
/// box's sensors read about 40–60).
const _rssiFull = 100;

/// Settings → Sensors: each zone's temperature, signal, battery and clash
/// from `getSystemData` (no login needed), plus ductbridge's diagnostics
/// (how long since a reading changed, recent events) when logged in.
class SensorsScreen extends StatefulWidget {
  const SensorsScreen({
    super.key,
    required this.controller,
    required this.admin,
  });

  final AirconController controller;
  final DuctbridgeAdmin admin;

  @override
  State<SensorsScreen> createState() => _SensorsScreenState();
}

class _SensorsScreenState extends State<SensorsScreen> {
  Map<String, Object?>? _diag;
  String? _diagError;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    final a = widget.admin;
    if (a.auth == AdminAuth.unknown || a.auth == AdminAuth.failed) {
      await a.check();
    }
    if (!a.ready) {
      if (mounted) setState(() => _diagError = a.message ?? needLoginText);
      return;
    }
    try {
      final d = await a.diagnostics();
      if (!mounted) return;
      setState(() {
        _diag = d;
        _diagError = null;
      });
    } on Object catch (e) {
      if (mounted) setState(() => _diagError = '$e');
    }
  }

  /// Logging in would help (not a connection or setup problem).
  bool get _needsLogin =>
      widget.admin.auth == AdminAuth.loggedOut ||
      widget.admin.auth == AdminAuth.unknown;

  Map<String, Object?>? _zoneDiag(int n) {
    final z = _diag?['zones'];
    final d = z is Map ? z['$n'] : null;
    return d is Map<String, Object?> ? d : null;
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: const Text('Sensors'),
        actions: [
          IconButton(
            icon: const Icon(Icons.refresh),
            tooltip: 'Refresh',
            onPressed: () {
              widget.controller.refresh();
              _load();
            },
          ),
        ],
      ),
      body: ListenableBuilder(
        listenable: widget.controller,
        builder: (context, _) {
          final ac = widget.controller.data?.aircon;
          if (ac == null) {
            return const Center(child: CircularProgressIndicator());
          }
          final events = _diag?['events'];
          return ListView(
            padding: const EdgeInsets.only(bottom: 32),
            children: [
              for (final z in ac.zones)
                _ZoneSensor(zone: z, diag: _zoneDiag(z.number)),
              const Divider(),
              _Header('Recent events'),
              if (_diagError != null)
                ListTile(
                  leading: Icon(
                    _needsLogin ? Icons.lock_outline : Icons.refresh,
                  ),
                  title: Text(_diagError!),
                  onTap: !_needsLogin
                      ? _load
                      : () => Navigator.of(context)
                            .push(
                              MaterialPageRoute<void>(
                                builder: (_) =>
                                    LoginScreen(admin: widget.admin),
                              ),
                            )
                            .then((_) => _load()),
                )
              else if (events is List && events.isEmpty)
                const ListTile(
                  title: Text('No sensor changes since ductbridge started'),
                )
              else if (events is List)
                for (final e in events.whereType<Map<String, Object?>>())
                  _EventTile(event: e, zones: ac.zones),
            ],
          );
        },
      ),
    );
  }
}

class _ZoneSensor extends StatelessWidget {
  const _ZoneSensor({required this.zone, required this.diag});

  final Zone zone;
  final Map<String, Object?>? diag;

  @override
  Widget build(BuildContext context) {
    final z = zone;
    final scheme = Theme.of(context).colorScheme;
    final text = Theme.of(context).textTheme;
    final unchanged = _unchanged(diag);
    final missing = diag?['mayBeMissing'] == true;
    final flags = [
      if (z.lowBattery) 'low battery (or not heard from)',
      if (z.sensorClash) 'sensor clash',
      if (missing) 'sensor may be missing',
    ];
    return ListTile(
      leading: Icon(
        z.hasSensor ? Icons.thermostat : Icons.air,
        color: flags.isEmpty ? null : scheme.error,
      ),
      title: Text(z.name),
      subtitle: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (!z.hasSensor)
            const Text('No sensor')
          else ...[
            Row(
              children: [
                Text('${z.measuredTemp.toStringAsFixed(1)} °   '),
                const Icon(Icons.wifi, size: 16),
                const SizedBox(width: 4),
                SizedBox(
                  width: 64,
                  child: LinearProgressIndicator(
                    value: (z.rssi / _rssiFull).clamp(0, 1).toDouble(),
                  ),
                ),
                const SizedBox(width: 6),
                Text('${z.rssi}'),
              ],
            ),
            if (unchanged != null) Text(unchanged, style: text.bodySmall),
          ],
          if (flags.isNotEmpty)
            Text(flags.join(' · '), style: TextStyle(color: scheme.error)),
        ],
      ),
      isThreeLine: z.hasSensor,
    );
  }
}

/// "Not changed for …" from the diagnostics, or null.
String? _unchanged(Map<String, Object?>? d) {
  if (d == null || d['sensor'] != true) return null;
  final watched = _int(d['watchedSeconds']) ?? 0;
  final t = _int(d['tempChangedSecondsAgo']);
  final r = _int(d['rssiChangedSecondsAgo']);
  final changes = [?t, ?r];
  if (changes.isEmpty) return 'Not changed for ${formatAge(watched)} or more';
  final last = changes.reduce((a, b) => a < b ? a : b);
  return 'Last changed ${formatAge(last)} ago';
}

int? _int(Object? v) => v is num ? v.round() : null;

/// 42 s, 5 min, 3 h 10 min, 2 d 4 h.
String formatAge(int seconds) {
  if (seconds < 60) return '$seconds s';
  final m = seconds ~/ 60;
  if (m < 60) return '$m min';
  final h = m ~/ 60;
  if (h < 48) return m % 60 == 0 ? '$h h' : '$h h ${m % 60} min';
  final d = h ~/ 24;
  return h % 24 == 0 ? '$d d' : '$d d ${h % 24} h';
}

class _EventTile extends StatelessWidget {
  const _EventTile({required this.event, required this.zones});

  final Map<String, Object?> event;
  final List<Zone> zones;

  String _name(int n) {
    for (final z in zones) {
      if (z.number == n) return z.name;
    }
    return 'Zone $n';
  }

  @override
  Widget build(BuildContext context) {
    final n = _int(event['zone']) ?? 0;
    final on = event['on'] == true;
    final what = switch (event['event']) {
      'lowBattery' => on ? 'low battery' : 'battery OK again',
      'sensorClash' => on ? 'sensor clash' : 'clash cleared',
      'sensorFitted' => on ? 'sensor appeared' : 'sensor gone',
      final other => '$other',
    };
    final readings = event['zones'];
    final parts = <String>[];
    if (readings is Map) {
      for (final e in readings.entries) {
        final r = e.value;
        if (r is! Map) continue;
        final t = r['measuredTemp'];
        final s = r['rssi'];
        parts.add(
          '${_name(int.tryParse('${e.key}') ?? 0)} '
          '${t is num ? '${t.toStringAsFixed(1)} °' : '–'}'
          ' · ${s is num ? s : '–'}',
        );
      }
    }
    return ListTile(
      leading: Icon(on ? Icons.warning_amber : Icons.check_circle_outline),
      title: Text(
        '${_name(n)}: $what · ${formatAge(_int(event['secondsAgo']) ?? 0)} ago',
      ),
      subtitle: parts.isEmpty ? null : Text(parts.join('\n')),
    );
  }
}

class _Header extends StatelessWidget {
  const _Header(this.title);

  final String title;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 16, 16, 8),
      child: Text(
        title,
        style: Theme.of(context).textTheme.titleSmall
            ?.copyWith(color: Theme.of(context).colorScheme.primary),
      ),
    );
  }
}
