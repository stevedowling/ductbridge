import 'package:material_ui/material_ui.dart';

import '../model/system.dart';
import '../state/controller.dart';
import 'theme.dart';

/// Shows running timers, or a chip to set one.
class TimerChips extends StatelessWidget {
  const TimerChips({super.key, required this.controller, required this.info});

  final AirconController controller;
  final AirconInfo info;

  @override
  Widget build(BuildContext context) {
    final chips = <Widget>[
      if (info.countDownToOn > 0)
        InputChip(
          avatar: const Icon(Icons.timer_outlined, size: 18),
          label: Text('On in ${formatMinutes(info.countDownToOn)}'),
          onPressed: () => showTimersSheet(context, controller),
          onDeleted: () => controller.setTimer(turnOn: true, minutes: 0),
          deleteButtonTooltipMessage: 'Cancel on timer',
        ),
      if (info.countDownToOff > 0)
        InputChip(
          avatar: const Icon(Icons.timer_outlined, size: 18),
          label: Text('Off in ${formatMinutes(info.countDownToOff)}'),
          onPressed: () => showTimersSheet(context, controller),
          onDeleted: () => controller.setTimer(turnOn: false, minutes: 0),
          deleteButtonTooltipMessage: 'Cancel off timer',
        ),
      if (info.countDownToOn == 0 && info.countDownToOff == 0)
        ActionChip(
          avatar: const Icon(Icons.timer_outlined, size: 18),
          label: Text(info.on ? 'Turn off later' : 'Turn on later'),
          onPressed: () => showTimersSheet(context, controller),
        ),
    ];
    return Wrap(
      alignment: WrapAlignment.center,
      spacing: 8,
      runSpacing: 4,
      children: chips,
    );
  }
}

const _presets = [30, 60, 120, 240, 480];

Future<void> showTimersSheet(
  BuildContext context,
  AirconController controller,
) {
  return showModalBottomSheet<void>(
    context: context,
    showDragHandle: true,
    useSafeArea: true,
    builder: (context) => ListenableBuilder(
      listenable: controller,
      builder: (context, _) {
        final info = controller.data?.aircon.info;
        if (info == null) return const SizedBox.shrink();
        return SingleChildScrollView(
          padding: const EdgeInsets.fromLTRB(24, 0, 24, 24),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              Text('Timers', style: Theme.of(context).textTheme.titleLarge),
              const SizedBox(height: 16),
              _TimerRow(
                title: 'Turn on in',
                minutes: info.countDownToOn,
                onSelected: (m) =>
                    controller.setTimer(turnOn: true, minutes: m),
              ),
              const SizedBox(height: 20),
              _TimerRow(
                title: 'Turn off in',
                minutes: info.countDownToOff,
                onSelected: (m) =>
                    controller.setTimer(turnOn: false, minutes: m),
              ),
            ],
          ),
        );
      },
    ),
  );
}

class _TimerRow extends StatelessWidget {
  const _TimerRow({
    required this.title,
    required this.minutes,
    required this.onSelected,
  });

  final String title;
  final int minutes;
  final ValueChanged<int> onSelected;

  @override
  Widget build(BuildContext context) {
    final text = Theme.of(context).textTheme;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            Expanded(child: Text(title, style: text.titleMedium)),
            Text(
              minutes == 0 ? 'Not set' : formatMinutes(minutes),
              style: text.bodyLarge,
            ),
          ],
        ),
        const SizedBox(height: 8),
        Wrap(
          spacing: 8,
          runSpacing: 8,
          children: [
            for (final p in _presets)
              ActionChip(
                label: Text(formatMinutes(p)),
                onPressed: () => onSelected(p),
              ),
            if (minutes > 0)
              ActionChip(
                avatar: const Icon(Icons.close, size: 18),
                label: const Text('Cancel'),
                onPressed: () => onSelected(0),
              ),
          ],
        ),
      ],
    );
  }
}
