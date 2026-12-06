import 'package:material_ui/material_ui.dart';

import '../model/system.dart';
import '../state/controller.dart';
import 'schedule_widgets.dart';

/// Events: "when a room gets too hot (or cold), change the aircon".
class EventsScreen extends StatelessWidget {
  const EventsScreen({super.key, required this.controller});

  final AirconController controller;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: controller,
      builder: (context, _) {
        final data = controller.data;
        final monitors = data?.monitors ?? const <Monitor>[];
        return Scaffold(
          appBar: AppBar(title: const Text('Events')),
          floatingActionButton: FloatingActionButton.extended(
            icon: const Icon(Icons.add),
            label: const Text('New event'),
            onPressed: data == null ? null : () => _open(context, null),
          ),
          body: monitors.isEmpty
              ? const _Empty()
              : ListView(
                  padding: const EdgeInsets.only(bottom: 96),
                  children: [
                    for (final m in monitors)
                      ListTile(
                        key: ValueKey('monitor-${m.id}'),
                        leading: Icon(
                          m.below ? Icons.ac_unit : Icons.wb_sunny_outlined,
                        ),
                        title: Text(m.name),
                        subtitle: Text(describeMonitor(m)),
                        isThreeLine: true,
                        onTap: () => _open(context, m),
                        trailing: Switch(
                          value: m.enabled,
                          onChanged: (on) =>
                              controller.setMonitorEnabled(m, on),
                        ),
                      ),
                  ],
                ),
        );
      },
    );
  }

  void _open(BuildContext context, Monitor? m) {
    Navigator.of(context).push(
      MaterialPageRoute<void>(
        builder: (_) => EventEditor(controller: controller, monitor: m),
      ),
    );
  }
}

class _Empty extends StatelessWidget {
  const _Empty();

  @override
  Widget build(BuildContext context) {
    return const Center(
      child: Padding(
        padding: EdgeInsets.all(32),
        child: Text(
          'No events yet.\n\nAn event changes the aircon when a room with a '
          'sensor gets warmer or cooler than you set, on the days and hours '
          'you choose.',
          textAlign: TextAlign.center,
        ),
      ),
    );
  }
}

/// One line for the trigger, one for when it is active.
String describeMonitor(Monitor m) {
  final what = !m.zoneTemp
      ? 'No room temperature trigger'
      : 'When a room is ${m.below ? 'below' : 'above'} ${formatTemp(m.threshold)}';
  final hours = m.allDay
      ? 'all day'
      : '${formatClock(m.startTime)}–${formatClock(m.endTime)}';
  final last = m.lastTriggered;
  return '$what\n${formatDays(m.activeDays)}, $hours'
      '${last == null ? '' : ' · last ${_ago(last)}'}';
}

String _ago(DateTime t) {
  final d = DateTime.now().difference(t);
  if (d.inMinutes < 1) return 'just now';
  if (d.inHours < 1) return '${d.inMinutes} min ago';
  if (d.inDays < 1) return '${d.inHours} h ago';
  return '${d.inDays} d ago';
}

class EventEditor extends StatefulWidget {
  const EventEditor({super.key, required this.controller, this.monitor});

  final AirconController controller;

  /// Null for a new event.
  final Monitor? monitor;

  @override
  State<EventEditor> createState() => _EventEditorState();
}

class _EventEditorState extends State<EventEditor> {
  late final Monitor? m = widget.monitor;
  late final _name = TextEditingController(text: m?.name ?? '');
  late bool _enabled = m?.enabled ?? true;
  late int _days = m?.activeDays ?? 0x7f;
  late bool _allDay = m?.allDay ?? true;
  late int _start = m == null || m!.allDay ? 12 * 60 : m!.startTime;
  late int _end = m == null || m!.allDay ? 18 * 60 : m!.endTime;
  late bool _below = m?.below ?? false;

  /// New events use the room temperature trigger; an existing one keeps
  /// its setting (it may use a trigger set in another app instead).
  late bool _zoneTemp = m?.zoneTemp ?? true;

  /// Chosen once, so a retried save updates the same event.
  late final String _id = m?.id ?? c.newId('m');
  late double _threshold = m?.threshold ?? 26;
  late bool _act = m?.airconAction ?? true;

  /// A new event starts with "turn on"; an existing one keeps what it has
  /// (possibly nothing for this aircon, e.g. one set up for another).
  late Map<String, Object?> _ac1 = copyJson(
    _map(_map(_map(m?.raw['actions'])?['aircons'])?['ac1']) ??
        (m == null
            ? const {
                'info': {'state': 'on'},
              }
            : const {}),
  );
  bool _saving = false;

  AirconController get c => widget.controller;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  String? _problem() {
    final name = _name.text.trim();
    if (name.isEmpty) return 'Give the event a name';
    if (name.length > 32) return 'Names are at most 32 characters';
    if (_days == 0) return 'Pick at least one day';
    if (!_allDay && _start == _end) return 'Start and end must differ';
    if (m == null && _act && _ac1.isEmpty) {
      return 'Choose what to change, or turn it off';
    }
    return null;
  }

  Map<String, Object?> _body(String id) {
    final raw = m?.raw ?? const <String, Object?>{};
    final events = copyJson(_map(raw['events']) ?? const {})
      ..remove('lastTriggeredTimestamp')
      ..putIfAbsent('zoneTempAirconId', () => 'ac1')
      ..addAll({
        'zoneTempEnabled': _zoneTemp,
        'zoneTempThresholdValue': _threshold,
        'zoneTempBelowThresholdSelected': _below,
      });
    final actions = copyJson(_map(raw['actions']) ?? const {});
    final aircons = copyJson(_map(actions['aircons']) ?? const {});
    if (_ac1.isEmpty) {
      aircons.remove('ac1');
    } else {
      aircons['ac1'] = _ac1;
    }
    actions
      ..['airconsEnabled'] = _act
      ..['aircons'] = aircons;
    final summary = _zoneTemp
        ? 'When a room is ${_below ? 'below' : 'above'} ${formatTemp(_threshold)}'
        : m?.summary ?? '';
    return {
      'id': id,
      'name': _name.text.trim(),
      'monitorEnabled': _enabled,
      'monitorSummary': summary,
      'activeDays': _days,
      'startTime': _allDay ? 0 : _start,
      'endTime': _allDay ? 0 : _end,
      'events': events,
      'actions': actions,
    };
  }

  Future<void> _save() async {
    final problem = _problem();
    if (problem != null) {
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(problem)));
      return;
    }
    setState(() => _saving = true);
    final ok = await c.saveMonitor(
      _body(_id),
      done: '${_name.text.trim()} saved',
    );
    if (!mounted) return;
    setState(() => _saving = false);
    if (ok) Navigator.of(context).pop();
  }

  Future<void> _delete() async {
    final sure = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text('Delete ${m!.name}?'),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: const Text('Cancel'),
          ),
          TextButton(
            onPressed: () => Navigator.pop(context, true),
            child: const Text('Delete'),
          ),
        ],
      ),
    );
    if (sure != true || !mounted) return;
    if (await c.deleteMonitor(m!) && mounted) Navigator.of(context).pop();
  }

  @override
  Widget build(BuildContext context) {
    final zones = c.data?.aircon.zones ?? const <Zone>[];
    final others = m?.otherTriggers ?? const <String>[];
    return Scaffold(
      appBar: AppBar(
        title: Text(m == null ? 'New event' : 'Edit event'),
        actions: [
          if (m != null)
            IconButton(
              icon: const Icon(Icons.delete_outline),
              tooltip: 'Delete',
              onPressed: _saving ? null : _delete,
            ),
          TextButton(
            onPressed: _saving ? null : _save,
            child: const Text('Save'),
          ),
        ],
      ),
      body: ListView(
        padding: const EdgeInsets.fromLTRB(16, 8, 16, 32),
        children: [
          TextField(
            key: const ValueKey('name'),
            controller: _name,
            maxLength: 32,
            decoration: const InputDecoration(labelText: 'Name'),
          ),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text('Enabled'),
            value: _enabled,
            onChanged: (v) => setState(() => _enabled = v),
          ),
          if (others.isNotEmpty)
            Card(
              child: ListTile(
                leading: const Icon(Icons.info_outline),
                title: Text('Also has: ${others.join(', ')}'),
                subtitle: const Text(
                  'Set in another app. ductbridge keeps it but only acts on '
                  'room temperature and aircon settings.',
                ),
              ),
            ),
          const EditorHeading('When'),
          SwitchListTile(
            key: const ValueKey('zoneTemp'),
            contentPadding: EdgeInsets.zero,
            title: const Text('Room temperature'),
            value: _zoneTemp,
            onChanged: (v) => setState(() => _zoneTemp = v),
          ),
          if (_zoneTemp) ...[
            ListTile(
              contentPadding: EdgeInsets.zero,
              title: const Text('A room with a sensor is'),
              trailing: SegmentedButton<bool>(
                segments: const [
                  ButtonSegment(value: false, label: Text('Above')),
                  ButtonSegment(value: true, label: Text('Below')),
                ],
                selected: {_below},
                onSelectionChanged: (s) => setState(() => _below = s.first),
              ),
            ),
            Align(
              alignment: Alignment.centerRight,
              child: ValueStepper(
                key: const ValueKey('threshold'),
                value: _threshold,
                min: 10,
                max: 40,
                step: 0.5,
                format: formatTemp,
                onChanged: (v) => setState(() => _threshold = v),
              ),
            ),
          ],
          const EditorHeading('Days and hours'),
          DaysPicker(days: _days, onChanged: (d) => setState(() => _days = d)),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text('All day'),
            value: _allDay,
            onChanged: (v) => setState(() => _allDay = v),
          ),
          if (!_allDay) ...[
            TimeTile(
              title: 'From',
              minutes: _start,
              onChanged: (v) => setState(() => _start = v),
            ),
            TimeTile(
              title: 'Until',
              minutes: _end,
              onChanged: (v) => setState(() => _end = v),
            ),
          ],
          const EditorHeading('Then'),
          SwitchListTile(
            key: const ValueKey('act'),
            contentPadding: EdgeInsets.zero,
            title: const Text('Change the aircon'),
            value: _act,
            onChanged: (v) => setState(() => _act = v),
          ),
          if (_act)
            AirconSettingsForm(
              initial: _ac1,
              zones: zones,
              onChanged: (v) => _ac1 = v,
            ),
        ],
      ),
    );
  }
}

Map<String, Object?>? _map(Object? v) => v is Map<String, Object?> ? v : null;
