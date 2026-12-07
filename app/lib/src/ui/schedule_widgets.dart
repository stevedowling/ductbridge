import 'package:material_ui/material_ui.dart';

import '../model/system.dart';

/// "06:30" for minutes after midnight.
String formatClock(int minutes) {
  final h = (minutes ~/ 60) % 24;
  final m = minutes % 60;
  return '${h.toString().padLeft(2, '0')}:${m.toString().padLeft(2, '0')}';
}

/// "Every day", "Weekdays", "Weekends", "No days", or "Mon, Wed, Fri".
String formatDays(int days) {
  final d = days & 0x7f;
  if (d == 0x7f) return 'Every day';
  if (d == 0x3e) return 'Weekdays';
  if (d == 0x41) return 'Weekends';
  if (d == 0) return 'No days';
  return [
    for (var i = 0; i < 7; i++)
      if (d >> i & 1 == 1) weekdayNames[i],
  ].join(', ');
}

/// A deep copy of a JSON map, so editing never touches the reported data.
Map<String, Object?> copyJson(Map<String, Object?> m) => {
  for (final e in m.entries) e.key: _copy(e.value),
};

Object? _copy(Object? v) => switch (v) {
  Map<String, Object?>() => copyJson(v),
  List() => [for (final x in v) _copy(x)],
  _ => v,
};

/// Seven day chips (Sunday first, as `activeDays` counts).
class DaysPicker extends StatelessWidget {
  const DaysPicker({super.key, required this.days, required this.onChanged});

  final int days;
  final ValueChanged<int> onChanged;

  @override
  Widget build(BuildContext context) {
    return Wrap(
      spacing: 6,
      runSpacing: 6,
      children: [
        for (var i = 0; i < 7; i++)
          FilterChip(
            key: ValueKey('day$i'),
            label: Text(weekdayNames[i]),
            showCheckmark: false,
            selected: days >> i & 1 == 1,
            onSelected: (on) =>
                onChanged(on ? days | 1 << i : days & ~(1 << i)),
          ),
      ],
    );
  }
}

/// A list tile showing a time of day; tapping picks a new one.
class TimeTile extends StatelessWidget {
  const TimeTile({
    super.key,
    required this.title,
    required this.minutes,
    required this.onChanged,
    this.enabled = true,
  });

  final String title;
  final int minutes;
  final ValueChanged<int> onChanged;
  final bool enabled;

  @override
  Widget build(BuildContext context) {
    return ListTile(
      contentPadding: EdgeInsets.zero,
      enabled: enabled,
      title: Text(title),
      trailing: Text(
        formatClock(minutes),
        style: Theme.of(context).textTheme.titleMedium,
      ),
      onTap: () async {
        final t = await showTimePicker(
          context: context,
          initialTime: TimeOfDay(hour: minutes ~/ 60, minute: minutes % 60),
        );
        if (t != null) onChanged(t.hour * 60 + t.minute);
      },
    );
  }
}

/// −/+ buttons around a value.
class ValueStepper extends StatelessWidget {
  const ValueStepper({
    super.key,
    required this.value,
    required this.min,
    required this.max,
    required this.step,
    required this.format,
    required this.onChanged,
  });

  final double value;
  final double min;
  final double max;
  final double step;
  final String Function(double) format;
  final ValueChanged<double> onChanged;

  @override
  Widget build(BuildContext context) {
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        IconButton(
          icon: const Icon(Icons.remove),
          tooltip: 'Lower',
          onPressed: value - step >= min - 1e-9
              ? () => onChanged(value - step)
              : null,
        ),
        SizedBox(
          width: 64,
          child: Text(
            format(value),
            textAlign: TextAlign.center,
            style: Theme.of(context).textTheme.titleMedium,
          ),
        ),
        IconButton(
          icon: const Icon(Icons.add),
          tooltip: 'Raise',
          onPressed: value + step <= max + 1e-9
              ? () => onChanged(value + step)
              : null,
        ),
      ],
    );
  }
}

String formatTemp(double t) =>
    '${t.toStringAsFixed(t == t.roundToDouble() ? 0 : 1)}°';

/// Section heading inside an editor.
class EditorHeading extends StatelessWidget {
  const EditorHeading(this.text, {super.key});

  final String text;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.only(top: 20, bottom: 4),
      child: Text(
        text,
        style: Theme.of(context).textTheme.titleSmall
            ?.copyWith(color: Theme.of(context).colorScheme.primary),
      ),
    );
  }
}

const _modes = {
  'cool': 'Cool',
  'heat': 'Heat',
  'vent': 'Fan only',
  'dry': 'Dry',
  'auto': 'Auto',
};

const _fans = {
  'low': 'Low',
  'medium': 'Medium',
  'high': 'High',
  'auto': 'Auto (unit decides)',
  'autoAA': 'Auto (room sensors)',
};

/// Edits aircon settings as scenes and events store them (`aircons.ac1`:
/// `info` and `zones`, each field optional: a field left out stays as it
/// is when they run). Fields this form does not know are kept.
class AirconSettingsForm extends StatefulWidget {
  const AirconSettingsForm({
    super.key,
    required this.initial,
    required this.zones,
    required this.onChanged,
  });

  /// The stored `ac1`.
  final Map<String, Object?> initial;

  /// This system's zones (names, which have sensors).
  final List<Zone> zones;
  final ValueChanged<Map<String, Object?>> onChanged;

  @override
  State<AirconSettingsForm> createState() => _AirconSettingsFormState();
}

class _AirconSettingsFormState extends State<AirconSettingsForm> {
  late final Map<String, Object?> _ac1 = copyJson(widget.initial);

  Map<String, Object?> get _info =>
      (_ac1['info'] ??= <String, Object?>{}) as Map<String, Object?>;

  Map<String, Object?> _zone(String key) {
    final zones =
        (_ac1['zones'] ??= <String, Object?>{}) as Map<String, Object?>;
    return (zones[key] ??= <String, Object?>{}) as Map<String, Object?>;
  }

  void _set(Map<String, Object?> m, String key, Object? value) {
    setState(() {
      if (value == null) {
        m.remove(key);
      } else {
        m[key] = value;
      }
      // Leave out what is empty, so "nothing set" is `{}`.
      final zones = _ac1['zones'];
      if (zones is Map<String, Object?>) {
        zones.removeWhere((_, z) => z is Map && z.isEmpty);
        if (zones.isEmpty) _ac1.remove('zones');
      }
      if (_info.isEmpty) _ac1.remove('info');
    });
    widget.onChanged(copyJson(_ac1));
  }

  @override
  Widget build(BuildContext context) {
    final info = _ac1['info'] is Map<String, Object?>
        ? _ac1['info'] as Map<String, Object?>
        : const <String, Object?>{};
    final setTemp = info['setTemp'];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _Choice(
          key: const ValueKey('power'),
          label: 'Power',
          value: info['state'],
          options: const {'on': 'On', 'off': 'Off'},
          onChanged: (v) => _set(_info, 'state', v),
        ),
        _Choice(
          key: const ValueKey('mode'),
          label: 'Mode',
          value: info['mode'],
          options: {
            ..._modes,
            if (info['mode'] == 'myauto') 'myauto': 'MyAuto',
          },
          onChanged: (v) => _set(_info, 'mode', v),
        ),
        _Choice(
          key: const ValueKey('fan'),
          label: 'Fan',
          value: info['fan'],
          options: _fans,
          onChanged: (v) => _set(_info, 'fan', v),
        ),
        _OptionalNumber(
          key: const ValueKey('setTemp'),
          label: 'Temperature',
          value: setTemp is num ? setTemp.toDouble() : null,
          start: 24,
          min: minSetTemp,
          max: maxSetTemp,
          step: 0.5,
          format: formatTemp,
          onChanged: (v) => _set(_info, 'setTemp', v),
        ),
        if (widget.zones.isNotEmpty) ...[
          const EditorHeading('Zones'),
          for (final z in widget.zones) _zoneRow(z),
        ],
      ],
    );
  }

  Widget _zoneRow(Zone z) {
    final zones = _ac1['zones'];
    final cur =
        zones is Map<String, Object?> && zones[z.key] is Map<String, Object?>
        ? zones[z.key] as Map<String, Object?>
        : const <String, Object?>{};
    final t = cur['setTemp'];
    final p = cur['value'];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _Choice(
          key: ValueKey('zone${z.number}'),
          label: z.name,
          value: cur['state'],
          options: const {'open': 'Open', 'close': 'Closed'},
          onChanged: (v) => _set(_zone(z.key), 'state', v),
        ),
        if (cur['state'] != 'close')
          Padding(
            padding: const EdgeInsets.only(left: 16),
            child: z.hasSensor
                ? _OptionalNumber(
                    label: 'Temperature',
                    value: t is num ? t.toDouble() : null,
                    start: 24,
                    min: minSetTemp,
                    max: maxSetTemp,
                    step: 0.5,
                    format: formatTemp,
                    onChanged: (v) => _set(_zone(z.key), 'setTemp', v),
                  )
                : _OptionalNumber(
                    label: 'Opening',
                    value: p is num ? p.toDouble() : null,
                    start: 100,
                    min: 5,
                    max: 100,
                    step: 5,
                    format: (v) => '${v.round()}%',
                    onChanged: (v) => _set(_zone(z.key), 'value', v?.round()),
                  ),
          ),
      ],
    );
  }
}

/// A labelled dropdown whose first option, "No change", leaves it out.
class _Choice extends StatelessWidget {
  const _Choice({
    super.key,
    required this.label,
    required this.value,
    required this.options,
    required this.onChanged,
  });

  final String label;
  final Object? value;
  final Map<String, String> options;
  final ValueChanged<String?> onChanged;

  @override
  Widget build(BuildContext context) {
    final v = value is String && options.containsKey(value)
        ? value as String
        : '';
    return ListTile(
      contentPadding: EdgeInsets.zero,
      title: Text(label),
      trailing: DropdownButton<String>(
        value: v,
        underline: const SizedBox(),
        items: [
          const DropdownMenuItem(value: '', child: Text('No change')),
          for (final e in options.entries)
            DropdownMenuItem(value: e.key, child: Text(e.value)),
        ],
        onChanged: (s) => onChanged(s == null || s.isEmpty ? null : s),
      ),
    );
  }
}

/// A number that can be left out ("No change") or set with a stepper.
class _OptionalNumber extends StatelessWidget {
  const _OptionalNumber({
    super.key,
    required this.label,
    required this.value,
    required this.start,
    required this.min,
    required this.max,
    required this.step,
    required this.format,
    required this.onChanged,
  });

  final String label;
  final double? value;
  final double start;
  final double min;
  final double max;
  final double step;
  final String Function(double) format;
  final ValueChanged<double?> onChanged;

  @override
  Widget build(BuildContext context) {
    final v = value;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        SwitchListTile(
          contentPadding: EdgeInsets.zero,
          title: Text(label),
          subtitle: v == null ? const Text('No change') : null,
          value: v != null,
          onChanged: (on) => onChanged(on ? start : null),
        ),
        if (v != null)
          Align(
            alignment: Alignment.centerRight,
            child: ValueStepper(
              value: v,
              min: min,
              max: max,
              step: step,
              format: format,
              onChanged: onChanged,
            ),
          ),
      ],
    );
  }
}
