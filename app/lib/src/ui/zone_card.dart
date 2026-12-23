import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../model/system.dart';
import '../state/controller.dart';
import 'climate_card.dart';
import 'theme.dart';

/// Height of a zone card, so the grid can lay them out evenly.
const double zoneCardHeight = 168;

/// Narrowest a zone card may be before the grid drops a column.
const double zoneCardMinWidth = 170;

class ZoneCard extends StatelessWidget {
  const ZoneCard({
    super.key,
    required this.controller,
    required this.zone,
    required this.isMyZone,
    required this.canBeMyZone,
    this.smartAuto = false,
  });

  final AirconController controller;
  final Zone zone;

  /// This zone's sensor drives the unit.
  final bool isMyZone;

  /// Whether the user may pick a zone to drive the unit (in any mode, on or
  /// off, unless ductbridge is choosing it).
  final bool canBeMyZone;

  /// Room-sensor auto (MyAuto) sets every sensor zone to its shared targets, so a zone's
  /// own setpoint cannot be changed then.
  final bool smartAuto;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final text = Theme.of(context).textTheme;
    final z = zone;
    final dim = z.open ? 1.0 : 0.55;

    return Card.filled(
      color: z.open ? scheme.surfaceContainerHigh : scheme.surfaceContainerLow,
      child: InkWell(
        onLongPress: () => _rename(context),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(16, 8, 8, 12),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Text(
                      z.name,
                      style: text.titleMedium,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                  if (z.error != 0)
                    Tooltip(
                      message: 'Zone fault (e.g. sensor battery)',
                      child: Icon(
                        Icons.warning_amber_rounded,
                        color: scheme.error,
                        size: 20,
                      ),
                    ),
                  // The MyZone room cannot be closed (the box reopens it):
                  // choose another MyZone first.
                  Tooltip(
                    message: isMyZone && z.open
                        ? 'MyZone cannot be closed: make another room MyZone first'
                        : '',
                    child: Semantics(
                      label: '${z.name} open',
                      child: Switch(
                        value: z.open,
                        onChanged: isMyZone && z.open
                            ? null
                            : (v) {
                                HapticFeedback.selectionClick();
                                controller.setZoneOpen(z, v);
                              },
                      ),
                    ),
                  ),
                ],
              ),
              Opacity(
                opacity: dim,
                child: Row(
                  children: [
                    Expanded(
                      child: FittedBox(
                        fit: BoxFit.scaleDown,
                        alignment: Alignment.centerLeft,
                        child: z.hasSensor
                            ? Text(
                                formatTemp(z.measuredTemp),
                                semanticsLabel:
                                    '${formatTemp(z.measuredTemp)} in the room',
                                style: text.headlineSmall?.copyWith(
                                  fontFeatures: const [
                                    FontFeature.tabularFigures(),
                                  ],
                                ),
                              )
                            : Text(
                                z.open ? '${z.percent}% open' : 'Closed',
                                style: text.titleMedium,
                              ),
                      ),
                    ),
                    if (z.hasSensor)
                      _MyZoneButton(
                        selected: isMyZone,
                        // MyZone moves to another room; it cannot be
                        // switched off (the box puts it back).
                        enabled: canBeMyZone && !isMyZone,
                        onPressed: () => controller.setMyZone(z.number),
                      ),
                  ],
                ),
              ),
              const Spacer(),
              Opacity(
                opacity: dim,
                child: z.hasSensor && smartAuto
                    ? SizedBox(
                        height: 40,
                        child: Center(
                          child: Text(
                            'Set ${formatTemp(z.setTemp)} · auto',
                            style: text.labelLarge,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                      )
                    : z.hasSensor
                    ? Row(
                        mainAxisAlignment: MainAxisAlignment.spaceBetween,
                        children: [
                          StepButton(
                            icon: Icons.remove,
                            tooltip: '${z.name}: cooler',
                            onPressed: z.setTemp > minSetTemp
                                ? () =>
                                      controller.setZoneTemp(z, z.setTemp - 0.5)
                                : null,
                          ),
                          Expanded(
                            child: FittedBox(
                              fit: BoxFit.scaleDown,
                              child: Text(
                                'Set ${formatTemp(z.setTemp)}',
                                style: text.titleSmall?.copyWith(
                                  fontFeatures: const [
                                    FontFeature.tabularFigures(),
                                  ],
                                ),
                              ),
                            ),
                          ),
                          StepButton(
                            icon: Icons.add,
                            tooltip: '${z.name}: warmer',
                            onPressed: z.setTemp < maxSetTemp
                                ? () =>
                                      controller.setZoneTemp(z, z.setTemp + 0.5)
                                : null,
                          ),
                        ],
                      )
                    : !z.open
                    ? const SizedBox(height: 48)
                    : Slider(
                        value: z.percent.clamp(5, 100).toDouble(),
                        min: 5,
                        max: 100,
                        divisions: 19,
                        label: '${z.percent}%',
                        semanticFormatterCallback: (v) => '${v.round()}% open',
                        onChanged: (v) =>
                            controller.setZonePercent(z, v.round()),
                      ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Future<void> _rename(BuildContext context) async {
    final name = await showRenameDialog(context, 'Rename zone', zone.name);
    if (name != null) controller.renameZone(zone, name);
  }
}

class _MyZoneButton extends StatelessWidget {
  const _MyZoneButton({
    required this.selected,
    required this.enabled,
    required this.onPressed,
  });

  final bool selected;
  final bool enabled;
  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    // A target, not a star (a star reads as "favourite").
    return IconButton(
      isSelected: selected,
      icon: const Icon(Icons.location_searching),
      selectedIcon: Icon(Icons.my_location, color: scheme.primary),
      tooltip: selected
          ? 'MyZone: the unit follows this room\'s temperature'
          : 'Make this room MyZone (the unit follows its temperature)',
      onPressed: enabled
          ? () {
              HapticFeedback.selectionClick();
              onPressed();
            }
          : null,
    );
  }
}

/// Asks for a new name (1–32 characters). Null when cancelled.
Future<String?> showRenameDialog(
  BuildContext context,
  String title,
  String current,
) {
  return showDialog<String>(
    context: context,
    builder: (context) => _RenameDialog(title: title, current: current),
  );
}

class _RenameDialog extends StatefulWidget {
  const _RenameDialog({required this.title, required this.current});

  final String title;
  final String current;

  @override
  State<_RenameDialog> createState() => _RenameDialogState();
}

class _RenameDialogState extends State<_RenameDialog> {
  late final TextEditingController _text = TextEditingController(
    text: widget.current,
  );

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  void _submit() {
    final v = _text.text.trim();
    if (v.isEmpty || v == widget.current) {
      Navigator.pop(context);
    } else {
      Navigator.pop(context, v);
    }
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: Text(widget.title),
      content: TextField(
        controller: _text,
        autofocus: true,
        maxLength: 32,
        textCapitalization: TextCapitalization.words,
        inputFormatters: [
          FilteringTextInputFormatter.deny(RegExp(r'[\x00-\x1f\x7f]')),
        ],
        onSubmitted: (_) => _submit(),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('Cancel'),
        ),
        FilledButton(onPressed: _submit, child: const Text('Save')),
      ],
    );
  }
}
