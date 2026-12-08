import 'package:material_ui/material_ui.dart';

import '../state/admin.dart';
import '../state/controller.dart';
import 'tuning_screens.dart';

/// Settings → Auto mode and fan: what Auto on the main screen means. The
/// two choices are the official app's MyAuto and MyFan options (switched
/// through `setAircon`, so they need no ductbridge login).
class AutoScreen extends StatelessWidget {
  const AutoScreen({super.key, required this.controller, required this.admin});

  final AirconController controller;
  final DuctbridgeAdmin admin;

  @override
  Widget build(BuildContext context) {
    final text = Theme.of(context).textTheme;
    final scheme = Theme.of(context).colorScheme;
    return Scaffold(
      appBar: AppBar(title: const Text('Auto mode and fan')),
      body: ListenableBuilder(
        listenable: controller,
        builder: (context, _) {
          final info = controller.data?.aircon.info;
          if (info == null) {
            return const Center(child: Text('Not connected to ductbridge'));
          }
          final enabled = controller.canControl;
          Widget header(String t) => Padding(
            padding: const EdgeInsets.fromLTRB(16, 20, 16, 4),
            child: Text(
              t,
              style: text.titleSmall?.copyWith(color: scheme.primary),
            ),
          );
          // One choice: false = unit decides, true = room sensors.
          Widget choice({
            required bool rooms,
            required String title,
            required String subtitle,
            bool available = true,
          }) => RadioListTile<bool>(
            value: rooms,
            enabled: enabled && available,
            title: Text(title),
            subtitle: Text(subtitle),
            isThreeLine: true,
          );
          Widget group(
            bool value,
            ValueChanged<bool> onPick,
            List<Widget> choices,
          ) => RadioGroup<bool>(
            groupValue: value,
            onChanged: (v) {
              if (enabled && v != null && v != value) onPick(v);
            },
            child: Column(children: choices),
          );
          final roomMode = info.myAuto == true;
          final roomFan = info.smartFanEnabled == true;
          final caps = controller.capabilities;
          final cool = info.myAutoCoolTarget ?? 24;
          final heat = info.myAutoHeatTarget ?? 20;
          return ListView(
            children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 16, 16, 0),
                child: Text(
                  'What Auto does when you choose it on the main screen. '
                  'These are the official app\'s MyAuto and MyFan options: '
                  'changing them here changes them there and in Home '
                  'Assistant too.',
                  style: text.bodyMedium,
                ),
              ),
              header('Auto mode'),
              group(roomMode, controller.setAutoModeRooms, [
                choice(
                  rooms: false,
                  title: 'Unit decides',
                  subtitle:
                      'The air conditioner chooses heating or cooling from its '
                      'own sensor, aiming at the main temperature. Room '
                      'sensors are not used.',
                ),
                if (info.myAuto != null)
                  choice(
                    rooms: true,
                    title: 'Room sensors (MyAuto)',
                    subtitle:
                        'ductbridge chooses heating or cooling from every '
                        'room\'s sensor: cooling when a room is above the cool '
                        'target, heating when one is below the heat target. '
                        'Each room is set to the target in use and the room '
                        'that needs it most becomes MyZone.',
                  ),
              ]),
              if (info.myAuto != null) ...[
                if (roomMode) ...[
                  NumberStepper(
                    label: 'Cool above',
                    value: cool,
                    min: (heat + 4).clamp(20, 32).toDouble(),
                    max: 32,
                    step: 0.5,
                    unit: ' °',
                    onChanged: enabled
                        ? (v) =>
                              controller.setMyAutoTargets(cool: v, heat: heat)
                        : null,
                  ),
                  NumberStepper(
                    label: 'Heat below',
                    value: heat,
                    min: 16,
                    max: (cool - 4).clamp(16, 28).toDouble(),
                    step: 0.5,
                    unit: ' °',
                    help: 'At least 4° below the cool target',
                    onChanged: enabled
                        ? (v) =>
                              controller.setMyAutoTargets(cool: cool, heat: v)
                        : null,
                  ),
                ],
              ] else
                const ListTile(
                  leading: Icon(Icons.info_outline),
                  title: Text('Room-sensor auto is not offered'),
                  subtitle: Text(
                    'It is switched off in ductbridge\'s config file '
                    '(features).',
                  ),
                ),
              header('Auto fan'),
              group(roomFan, controller.setAutoFanRooms, [
                choice(
                  rooms: false,
                  available: caps.autoFan,
                  title: 'Unit decides',
                  subtitle: caps.autoFan
                      ? 'The air conditioner sets its own fan speed.'
                      : 'This unit has no automatic fan (ductbridge\'s '
                            'auto_fan setting), so Auto is not offered for '
                            'the fan unless room sensors are chosen.',
                ),
                if (info.smartFanEnabled != null)
                  choice(
                    rooms: true,
                    title: 'Room sensors (MyFan)',
                    subtitle:
                        'ductbridge picks low, medium or high from how far '
                        'each room is from its temperature and how open the '
                        'zones are. Low in Dry mode and during Quiet night.',
                  ),
              ]),
              if (info.smartFanEnabled == null)
                const ListTile(
                  leading: Icon(Icons.info_outline),
                  title: Text('Room-sensor fan is not offered'),
                  subtitle: Text(
                    'It is switched off in ductbridge\'s config file '
                    '(features).',
                  ),
                ),
              if (caps.autoFanRefused)
                ListTile(
                  leading: Icon(Icons.warning_amber, color: scheme.error),
                  title: const Text('The unit refused automatic fan'),
                  subtitle: const Text(
                    'ductbridge\'s auto_fan setting may be wrong: if the unit '
                    'has no automatic fan, set auto_fan = false in '
                    '/etc/ductbridge.conf and restart ductbridge.',
                  ),
                ),
              if (roomFan)
                ListTile(
                  leading: const Icon(Icons.tune),
                  title: const Text('Auto fan tuning'),
                  subtitle: const Text('How the speed is picked'),
                  trailing: const Icon(Icons.chevron_right),
                  onTap: () => Navigator.of(context).push(
                    MaterialPageRoute<void>(
                      builder: (_) => SmartFanScreen(
                        admin: admin,
                        zones: controller.data?.aircon.zones ?? const [],
                      ),
                    ),
                  ),
                ),
              const SizedBox(height: 24),
            ],
          );
        },
      ),
    );
  }
}
