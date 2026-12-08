import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../model/system.dart';
import '../state/controller.dart';
import 'theme.dart';

/// A titled group on the main screen.
class Section extends StatelessWidget {
  const Section({super.key, required this.title, required this.child});

  final String title;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(4, 20, 4, 8),
          child: Text(
            title,
            style: Theme.of(context).textTheme.titleSmall?.copyWith(
              color: Theme.of(context).colorScheme.onSurfaceVariant,
            ),
          ),
        ),
        child,
      ],
    );
  }
}

class ModeSelector extends StatelessWidget {
  const ModeSelector({super.key, required this.controller, required this.info});

  final AirconController controller;
  final AirconInfo info;

  @override
  Widget build(BuildContext context) {
    // One Auto: the unit's own, or ductbridge's room-sensor auto (MyAuto)
    // when that is switched on in Settings → Auto mode and fan.
    final auto = autoModeFor(info);
    final modes = [Mode.cool, Mode.heat, Mode.vent, Mode.dry, auto];
    final mode = info.mode;
    return _Choice<Mode>(
      values: modes,
      selected: mode == Mode.auto || mode == Mode.myAuto ? auto : mode,
      label: modeLabel,
      icon: modeIcon,
      onSelected: controller.setMode,
    );
  }
}

class FanSelector extends StatelessWidget {
  const FanSelector({super.key, required this.controller, required this.info});

  final AirconController controller;
  final AirconInfo info;

  @override
  Widget build(BuildContext context) {
    // One Auto: the unit's own, or ductbridge's room-sensor fan (MyFan)
    // when that is switched on in Settings → Auto mode and fan. None when
    // the unit has no automatic fan and MyFan is off.
    final auto = autoFanFor(info, controller.capabilities);
    final fans = [Fan.low, Fan.medium, Fan.high, ?auto];
    final fan = info.fan;
    return _Choice<Fan>(
      values: fans,
      selected: fan == Fan.auto || fan == Fan.smart ? auto : fan,
      label: fanLabel,
      onSelected: controller.setFan,
    );
  }
}

/// A row of toggle buttons that fits narrow phones: icons above labels,
/// equal widths.
class _Choice<T> extends StatelessWidget {
  const _Choice({
    required this.values,
    required this.selected,
    required this.label,
    required this.onSelected,
    this.icon,
  });

  final List<T> values;
  final T? selected;
  final String Function(T) label;
  final IconData Function(T)? icon;
  final ValueChanged<T> onSelected;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final text = Theme.of(context).textTheme;
    return Container(
      decoration: BoxDecoration(
        color: scheme.surfaceContainerHigh,
        borderRadius: BorderRadius.circular(20),
      ),
      padding: const EdgeInsets.all(4),
      child: Row(
        children: [
          for (final v in values)
            Expanded(
              child: Semantics(
                selected: v == selected,
                button: true,
                child: Padding(
                  padding: const EdgeInsets.all(2),
                  child: AnimatedContainer(
                    duration: const Duration(milliseconds: 200),
                    decoration: BoxDecoration(
                      color: v == selected
                          ? scheme.secondaryContainer
                          : Colors.transparent,
                      borderRadius: BorderRadius.circular(16),
                    ),
                    child: InkWell(
                      borderRadius: BorderRadius.circular(16),
                      onTap: () {
                        HapticFeedback.selectionClick();
                        onSelected(v);
                      },
                      child: ConstrainedBox(
                        constraints: const BoxConstraints(minHeight: 48),
                        child: Padding(
                          padding: const EdgeInsets.symmetric(vertical: 8),
                          child: Column(
                            mainAxisAlignment: MainAxisAlignment.center,
                            children: [
                              if (icon != null)
                                Icon(
                                  icon!(v),
                                  size: 22,
                                  color: v == selected
                                      ? scheme.onSecondaryContainer
                                      : scheme.onSurfaceVariant,
                                ),
                              Text(
                                label(v),
                                maxLines: 1,
                                overflow: TextOverflow.fade,
                                softWrap: false,
                                style: text.labelMedium?.copyWith(
                                  color: v == selected
                                      ? scheme.onSecondaryContainer
                                      : scheme.onSurfaceVariant,
                                  fontWeight: v == selected
                                      ? FontWeight.w600
                                      : FontWeight.w500,
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ),
        ],
      ),
    );
  }
}

/// Alerts from the unit: error code and filter cleaning.
class AlertCards extends StatelessWidget {
  const AlertCards({super.key, required this.controller, required this.info});

  final AirconController controller;
  final AirconInfo info;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Column(
      children: [
        if (info.errorCode.isNotEmpty)
          Padding(
            padding: const EdgeInsets.only(top: 12),
            child: Card(
              color: scheme.errorContainer,
              child: ListTile(
                leading: Icon(
                  Icons.error_outline,
                  color: scheme.onErrorContainer,
                ),
                title: Text(
                  'The unit reports error ${info.errorCode}',
                  style: TextStyle(color: scheme.onErrorContainer),
                ),
                subtitle: Text(
                  'Check the unit, or call your installer if it stays.',
                  style: TextStyle(color: scheme.onErrorContainer),
                ),
              ),
            ),
          ),
        if (info.filterClean)
          Padding(
            padding: const EdgeInsets.only(top: 12),
            child: Card(
              color: scheme.tertiaryContainer,
              child: ListTile(
                leading: Icon(
                  Icons.cleaning_services_outlined,
                  color: scheme.onTertiaryContainer,
                ),
                title: Text(
                  'Time to clean the filter',
                  style: TextStyle(color: scheme.onTertiaryContainer),
                ),
                trailing: TextButton(
                  onPressed: () => _confirmReset(context),
                  child: const Text('Reset'),
                ),
              ),
            ),
          ),
      ],
    );
  }

  Future<void> _confirmReset(BuildContext context) async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('Reset filter reminder?'),
        content: const Text('Do this after the filter has been cleaned.'),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: const Text('Not yet'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, true),
            child: const Text('Reset'),
          ),
        ],
      ),
    );
    if (ok == true) await controller.resetFilter();
  }
}

/// Switches for ductbridge's comfort features and fresh air. Only
/// features ductbridge offers on this system are shown. Room-sensor auto
/// mode and fan are chosen in Settings → Auto mode and fan instead.
class FeatureList extends StatelessWidget {
  const FeatureList({super.key, required this.controller, required this.info});

  final AirconController controller;
  final AirconInfo info;

  @override
  Widget build(BuildContext context) {
    final tiles = <Widget>[
      if (info.freshAir != null)
        _FeatureTile(
          icon: Icons.eco_outlined,
          title: 'Fresh air',
          value: info.freshAir!,
          onChanged: controller.setFreshAir,
        ),
      if (info.climateControl != null)
        _FeatureTile(
          icon: Icons.thermostat_auto_outlined,
          title: 'Climate control',
          help:
              'While heating or cooling, the main temperature follows the '
              'room furthest from its setting (it becomes MyZone).',
          value: info.climateControl!,
          onChanged: controller.setClimateControl,
        ),
      if (info.quietNight != null)
        _FeatureTile(
          icon: Icons.bedtime_outlined,
          title: 'Quiet night',
          status: info.quietNightRunning ? 'Running now' : null,
          help:
              'Overnight, once every room is cool enough, stops cooling and '
              'runs just the fan, which is quieter and saves power but lets '
              'humidity rise. Or, if set in Settings → Quiet night, keeps '
              'cooling on low fan instead. Cooling comes back if a room gets '
              'too warm; your settings return in the morning.',
          value: info.quietNight!,
          onChanged: controller.setQuietNight,
        ),
    ];
    if (tiles.isEmpty) return const SizedBox.shrink();
    return Section(
      title: 'Comfort',
      child: Card.filled(child: Column(children: tiles)),
    );
  }
}

/// A comfort switch: one line, with its explanation behind an info button
/// so the section stays compact.
class _FeatureTile extends StatelessWidget {
  const _FeatureTile({
    required this.icon,
    required this.title,
    required this.value,
    required this.onChanged,
    this.help,
    this.status,
  });

  final IconData icon;
  final String title;
  final bool value;
  final ValueChanged<bool> onChanged;
  final String? help;
  final String? status;

  @override
  Widget build(BuildContext context) {
    final help = this.help;
    final status = this.status;
    return SwitchListTile(
      secondary: Icon(icon),
      title: Row(
        children: [
          Flexible(child: Text(title)),
          if (help != null)
            IconButton(
              icon: const Icon(Icons.info_outline, size: 20),
              tooltip: 'About $title',
              visualDensity: VisualDensity.compact,
              onPressed: () => showDialog<void>(
                context: context,
                builder: (context) => AlertDialog(
                  title: Text(title),
                  content: Text(help),
                  actions: [
                    TextButton(
                      onPressed: () => Navigator.pop(context),
                      child: const Text('OK'),
                    ),
                  ],
                ),
              ),
            ),
        ],
      ),
      subtitle: status == null ? null : Text(status),
      value: value,
      onChanged: onChanged,
    );
  }
}

/// Scenes as chips; tap to run.
class SceneChips extends StatelessWidget {
  const SceneChips({super.key, required this.controller, required this.scenes});

  final AirconController controller;
  final List<Scene> scenes;

  @override
  Widget build(BuildContext context) {
    if (scenes.isEmpty) return const SizedBox.shrink();
    return Section(
      title: 'Scenes',
      child: Wrap(
        spacing: 8,
        runSpacing: 8,
        children: [
          for (final s in scenes)
            ActionChip(
              avatar: Icon(
                s.isUndo ? Icons.undo : Icons.play_arrow_rounded,
                size: 18,
              ),
              label: Text(s.isUndo ? 'Undo last scene' : s.name),
              onPressed: controller.canControl
                  ? () {
                      HapticFeedback.selectionClick();
                      controller.runScene(s);
                    }
                  : null,
            ),
        ],
      ),
    );
  }
}

/// The main screen's single Auto mode: ductbridge's room-sensor auto
/// (MyAuto) when it is switched on, else the unit's own.
Mode autoModeFor(AirconInfo info) =>
    info.myAuto == true ? Mode.myAuto : Mode.auto;

/// The main screen's single Auto fan: ductbridge's room-sensor fan (MyFan)
/// when it is switched on, else the unit's own; null when the unit has no
/// automatic fan either.
Fan? autoFanFor(AirconInfo info, Capabilities caps) {
  if (info.smartFanEnabled == true) return Fan.smart;
  return caps.autoFan ? Fan.auto : null;
}
