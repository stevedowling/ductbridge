import 'package:material_ui/material_ui.dart';

import '../model/system.dart';
import '../state/controller.dart';
import 'schedule_widgets.dart';

/// Scenes: saved aircon settings, run by hand or on a schedule.
class ScenesScreen extends StatelessWidget {
  const ScenesScreen({super.key, required this.controller});

  final AirconController controller;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: controller,
      builder: (context, _) {
        final data = controller.data;
        final scenes = data?.editableScenes ?? const <Scene>[];
        return Scaffold(
          appBar: AppBar(title: const Text('Scenes')),
          floatingActionButton: FloatingActionButton.extended(
            icon: const Icon(Icons.add),
            label: const Text('New scene'),
            onPressed: data == null ? null : () => _open(context, null),
          ),
          body: ListView(
            padding: const EdgeInsets.only(bottom: 96),
            children: [
              for (final s in scenes)
                ListTile(
                  key: ValueKey('scene-${s.id}'),
                  leading: Icon(
                    s.builtIn
                        ? Icons.star_outline
                        : Icons.auto_awesome_outlined,
                  ),
                  title: Text(s.name),
                  subtitle: Text(describeScene(s)),
                  onTap: () => _open(context, s),
                  trailing: s.aircon.isEmpty
                      ? null
                      : IconButton(
                          icon: const Icon(Icons.play_arrow),
                          tooltip: 'Run ${s.name}',
                          onPressed: () => controller.runScene(s),
                        ),
                ),
            ],
          ),
        );
      },
    );
  }

  void _open(BuildContext context, Scene? s) {
    Navigator.of(context).push(
      MaterialPageRoute<void>(
        builder: (_) => SceneEditor(controller: controller, scene: s),
      ),
    );
  }
}

/// What a scene sets, and when it runs.
String describeScene(Scene s) {
  final info = s.aircon['info'];
  final parts = <String>[];
  if (info is Map<String, Object?>) {
    if (info['state'] case final String st) {
      parts.add(st == 'on' ? 'On' : 'Off');
    }
    if (info['mode'] case final String m) parts.add(m);
    if (info['setTemp'] case final num t) parts.add(formatTemp(t.toDouble()));
  }
  final zones = s.aircon['zones'];
  if (zones is Map && zones.isNotEmpty) {
    parts.add('${zones.length} zone${zones.length == 1 ? '' : 's'}');
  }
  if (s.aircon.isEmpty) return 'Not set up: does nothing';
  final what = parts.isEmpty ? 'Aircon settings' : parts.join(', ');
  if (!s.builtIn && s.timerEnabled) {
    return '$what · ${formatDays(s.activeDays)} at ${formatClock(s.startTime)}';
  }
  return what;
}

class SceneEditor extends StatefulWidget {
  const SceneEditor({super.key, required this.controller, this.scene});

  final AirconController controller;

  /// Null for a new scene.
  final Scene? scene;

  @override
  State<SceneEditor> createState() => _SceneEditorState();
}

class _SceneEditorState extends State<SceneEditor> {
  late final Scene? s = widget.scene;
  late final bool _builtIn = s?.builtIn ?? false;

  /// Chosen once, so a retried save updates the same scene.
  late final String _id = s?.id ?? c.newId('s');
  late final _name = TextEditingController(text: s?.name ?? '');
  late Map<String, Object?> _ac1 = copyJson(
    s?.aircon ??
        const {
          'info': {'state': 'on'},
        },
  );
  late bool _timer = s?.timerEnabled ?? false;
  late int _days = s?.activeDays ?? 0x3e;
  // Stored times are kept even while their switch is off.
  late int _start = s?.raw['startTime'] is num ? s!.startTime : 7 * 60;
  late bool _stop = s?.stopEnabled ?? false;
  late int _stopTime = s?.raw['airconStopTime'] is num ? s!.stopTime : 8 * 60;
  bool _saving = false;

  AirconController get c => widget.controller;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  String? _problem() {
    final name = _name.text.trim();
    if (name.isEmpty) return 'Give the scene a name';
    if (name.length > 32) return 'Names are at most 32 characters';
    if (!_builtIn && _ac1.isEmpty) return 'Choose what the scene changes';
    // Built-ins have no schedule here (MySunset keeps its own switch).
    if (_builtIn) return null;
    if (_timer && _days == 0) return 'Pick at least one day';
    // ductbridge only turns the unit off later the same day.
    if (_timer && _stop && _stopTime <= _start) {
      return 'The off time must be after the start time';
    }
    return null;
  }

  Map<String, Object?> _body(String id) {
    final aircons = copyJson(
      s?.raw['aircons'] is Map<String, Object?>
          ? s!.raw['aircons'] as Map<String, Object?>
          : const {},
    );
    if (_ac1.isEmpty) {
      aircons.remove('ac1');
    } else {
      aircons['ac1'] = _ac1;
    }
    // A built-in keeps its name and takes only its settings.
    if (_builtIn) return {'id': id, 'aircons': aircons};
    return {
      'id': id,
      'name': _name.text.trim(),
      'aircons': aircons,
      'timerEnabled': _timer,
      'activeDays': _days,
      'startTime': _start,
      'airconStopTimeEnabled': _stop,
      'airconStopTime': _stopTime,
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
    final ok = await c.saveScene(
      _body(_id),
      done: '${_name.text.trim()} saved',
    );
    if (!mounted) return;
    setState(() => _saving = false);
    if (ok) Navigator.of(context).pop();
  }

  Future<void> _delete() async {
    final scene = s!;
    final sure = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text(
          scene.builtIn ? 'Clear ${scene.name}?' : 'Delete ${scene.name}?',
        ),
        content: scene.builtIn
            ? const Text('It will then do nothing until set up again.')
            : null,
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: const Text('Cancel'),
          ),
          TextButton(
            onPressed: () => Navigator.pop(context, true),
            child: Text(scene.builtIn ? 'Clear' : 'Delete'),
          ),
        ],
      ),
    );
    if (sure != true || !mounted) return;
    if (await c.deleteScene(scene) && mounted) Navigator.of(context).pop();
  }

  @override
  Widget build(BuildContext context) {
    final zones = c.data?.aircon.zones ?? const <Zone>[];
    return Scaffold(
      appBar: AppBar(
        title: Text(s == null ? 'New scene' : 'Edit scene'),
        actions: [
          if (s != null && (!_builtIn || s!.aircon.isNotEmpty))
            IconButton(
              icon: Icon(_builtIn ? Icons.restart_alt : Icons.delete_outline),
              tooltip: _builtIn ? 'Clear' : 'Delete',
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
            enabled: !_builtIn,
            maxLength: 32,
            decoration: InputDecoration(
              labelText: 'Name',
              helperText: _builtIn ? 'Built-in scenes keep their name' : null,
            ),
          ),
          const EditorHeading('Aircon'),
          AirconSettingsForm(
            initial: _ac1,
            zones: zones,
            onChanged: (v) => _ac1 = v,
          ),
          if (!_builtIn) ...[
            const EditorHeading('Schedule'),
            SwitchListTile(
              key: const ValueKey('timer'),
              contentPadding: EdgeInsets.zero,
              title: const Text('Run on a schedule'),
              value: _timer,
              onChanged: (v) => setState(() => _timer = v),
            ),
            if (_timer) ...[
              DaysPicker(
                days: _days,
                onChanged: (d) => setState(() => _days = d),
              ),
              TimeTile(
                title: 'Start at',
                minutes: _start,
                onChanged: (v) => setState(() => _start = v),
              ),
            ],
            // Also applies when the scene is run by hand.
            SwitchListTile(
              key: const ValueKey('stop'),
              contentPadding: EdgeInsets.zero,
              title: const Text('Turn the aircon off later'),
              subtitle: const Text('The same day, after the scene runs'),
              value: _stop,
              onChanged: (v) => setState(() => _stop = v),
            ),
            if (_stop)
              TimeTile(
                title: 'Off at',
                minutes: _stopTime,
                onChanged: (v) => setState(() => _stopTime = v),
              ),
          ],
        ],
      ),
    );
  }
}
