import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../model/system.dart';
import '../state/controller.dart';
import 'theme.dart';
import 'timers_sheet.dart';

/// The main card: power, what the unit is doing, and the setpoint.
class ClimateCard extends StatelessWidget {
  const ClimateCard({super.key, required this.controller, required this.data});

  final AirconController controller;
  final SystemData data;

  @override
  Widget build(BuildContext context) {
    final info = data.aircon.info;
    final scheme = modeScheme(context, info.effectiveMode, on: info.on);
    final text = Theme.of(context).textTheme;
    final myZone = info.myZone > 0 ? data.aircon.zone(info.myZone) : null;
    final smart = info.mode == Mode.myAuto;

    String status;
    if (!info.on) {
      status = 'Off';
    } else if (info.quietNightRunning) {
      status = '${modeDoing(info.effectiveMode)} · quiet night';
    } else {
      status = modeDoing(info.mode);
      if (smart && info.myAutoCurrentMode != null) {
        status = '$status · ${modeDoing(info.myAutoCurrentMode).toLowerCase()}';
      }
    }

    return AnimatedContainer(
      duration: const Duration(milliseconds: 350),
      curve: Curves.easeOut,
      decoration: BoxDecoration(
        borderRadius: BorderRadius.circular(28),
        gradient: LinearGradient(
          begin: Alignment.topLeft,
          end: Alignment.bottomRight,
          colors: info.on
              ? [scheme.primaryContainer, scheme.secondaryContainer]
              : [scheme.surfaceContainerHigh, scheme.surfaceContainerHigh],
        ),
      ),
      padding: const EdgeInsets.fromLTRB(20, 16, 16, 16),
      child: Theme(
        data: Theme.of(context).copyWith(colorScheme: scheme),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              children: [
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        info.name,
                        style: text.titleMedium?.copyWith(
                          color: scheme.onPrimaryContainer,
                        ),
                        overflow: TextOverflow.ellipsis,
                      ),
                      Semantics(
                        liveRegion: true,
                        child: Text(
                          status,
                          style: text.bodyMedium?.copyWith(
                            color: scheme.onPrimaryContainer.withValues(
                              alpha: 0.8,
                            ),
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
                _PowerButton(
                  on: info.on,
                  onPressed: () {
                    HapticFeedback.mediumImpact();
                    controller.setPower(!info.on);
                  },
                ),
              ],
            ),
            const SizedBox(height: 8),
            if (smart)
              _SmartTargets(controller: controller, info: info)
            else
              _Setpoint(
                value: info.setTemp,
                label: myZone != null
                    ? 'Set · following ${myZone.name}'
                    : 'Set temperature',
                onChanged: controller.setSetTemp,
              ),
            const SizedBox(height: 4),
            TimerChips(controller: controller, info: info),
          ],
        ),
      ),
    );
  }
}

class _PowerButton extends StatelessWidget {
  const _PowerButton({required this.on, required this.onPressed});

  final bool on;
  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Tooltip(
      message: on ? 'Turn off' : 'Turn on',
      child: Semantics(
        button: true,
        toggled: on,
        label: 'Power',
        child: SizedBox.square(
          dimension: 64,
          child: FilledButton(
            onPressed: onPressed,
            style: FilledButton.styleFrom(
              shape: const CircleBorder(),
              padding: EdgeInsets.zero,
              backgroundColor: on
                  ? scheme.primary
                  : scheme.surfaceContainerHighest,
              foregroundColor: on ? scheme.onPrimary : scheme.onSurfaceVariant,
            ),
            child: const Icon(Icons.power_settings_new, size: 30),
          ),
        ),
      ),
    );
  }
}

class _Setpoint extends StatelessWidget {
  const _Setpoint({
    required this.value,
    required this.label,
    required this.onChanged,
  });

  final double value;
  final String label;
  final ValueChanged<double> onChanged;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final text = Theme.of(context).textTheme;
    return Column(
      children: [
        Row(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            StepButton(
              icon: Icons.remove,
              tooltip: 'Cooler',
              large: true,
              onPressed: value > minSetTemp
                  ? () => onChanged(value - 0.5)
                  : null,
            ),
            Expanded(
              child: Semantics(
                label: label,
                value: formatTemp(value),
                increasedValue: formatTemp(value + 0.5),
                decreasedValue: formatTemp(value - 0.5),
                onIncrease: value < maxSetTemp
                    ? () => onChanged(value + 0.5)
                    : null,
                onDecrease: value > minSetTemp
                    ? () => onChanged(value - 0.5)
                    : null,
                child: ExcludeSemantics(
                  child: Text(
                    formatTemp(value),
                    textAlign: TextAlign.center,
                    style: text.displayLarge?.copyWith(
                      fontWeight: FontWeight.w300,
                      color: scheme.onPrimaryContainer,
                      fontFeatures: const [FontFeature.tabularFigures()],
                    ),
                  ),
                ),
              ),
            ),
            StepButton(
              icon: Icons.add,
              tooltip: 'Warmer',
              large: true,
              onPressed: value < maxSetTemp
                  ? () => onChanged(value + 0.5)
                  : null,
            ),
          ],
        ),
        Text(
          label,
          textAlign: TextAlign.center,
          overflow: TextOverflow.ellipsis,
          style: text.labelLarge?.copyWith(
            color: scheme.onPrimaryContainer.withValues(alpha: 0.75),
          ),
        ),
      ],
    );
  }
}

/// MyAuto: the box cools above one target and heats below the other.
class _SmartTargets extends StatelessWidget {
  const _SmartTargets({required this.controller, required this.info});

  final AirconController controller;
  final AirconInfo info;

  @override
  Widget build(BuildContext context) {
    final cool = info.myAutoCoolTarget ?? 24;
    final heat = info.myAutoHeatTarget ?? 20;
    return Row(
      children: [
        Expanded(
          child: _TargetColumn(
            label: 'Heat below',
            icon: Icons.local_fire_department_outlined,
            value: heat,
            min: 16,
            max: (cool - 4).clamp(16, 28).toDouble(),
            onChanged: (v) => controller.setMyAutoTargets(cool: cool, heat: v),
          ),
        ),
        Expanded(
          child: _TargetColumn(
            label: 'Cool above',
            icon: Icons.ac_unit,
            value: cool,
            min: (heat + 4).clamp(20, 32).toDouble(),
            max: 32,
            onChanged: (v) => controller.setMyAutoTargets(cool: v, heat: heat),
          ),
        ),
      ],
    );
  }
}

class _TargetColumn extends StatelessWidget {
  const _TargetColumn({
    required this.label,
    required this.icon,
    required this.value,
    required this.min,
    required this.max,
    required this.onChanged,
  });

  final String label;
  final IconData icon;
  final double value;
  final double min;
  final double max;
  final ValueChanged<double> onChanged;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final text = Theme.of(context).textTheme;
    return Column(
      children: [
        Row(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            Icon(icon, size: 16, color: scheme.onPrimaryContainer),
            const SizedBox(width: 4),
            Flexible(
              child: Text(
                label,
                overflow: TextOverflow.ellipsis,
                style: text.labelLarge?.copyWith(
                  color: scheme.onPrimaryContainer,
                ),
              ),
            ),
          ],
        ),
        Row(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            StepButton(
              icon: Icons.remove,
              tooltip: '$label: lower',
              onPressed: value > min ? () => onChanged(value - 0.5) : null,
            ),
            Flexible(
              child: FittedBox(
                fit: BoxFit.scaleDown,
                child: Text(
                  formatTemp(value),
                  style: text.headlineMedium?.copyWith(
                    color: scheme.onPrimaryContainer,
                    fontFeatures: const [FontFeature.tabularFigures()],
                  ),
                ),
              ),
            ),
            StepButton(
              icon: Icons.add,
              tooltip: '$label: higher',
              onPressed: value < max ? () => onChanged(value + 0.5) : null,
            ),
          ],
        ),
      ],
    );
  }
}

/// A round − / + button with a tooltip (which screen readers announce).
class StepButton extends StatelessWidget {
  const StepButton({
    super.key,
    required this.icon,
    required this.tooltip,
    required this.onPressed,
    this.large = false,
  });

  final IconData icon;
  final String tooltip;
  final VoidCallback? onPressed;
  final bool large;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return IconButton.filledTonal(
      icon: Icon(icon),
      tooltip: tooltip,
      iconSize: large ? 28 : 20,
      constraints: BoxConstraints.tight(Size.square(large ? 56 : 40)),
      style: large
          ? IconButton.styleFrom(
              backgroundColor: scheme.surface.withValues(alpha: 0.7),
              foregroundColor: scheme.onSurface,
            )
          : null,
      onPressed: onPressed == null
          ? null
          : () {
              HapticFeedback.selectionClick();
              onPressed!();
            },
    );
  }
}
