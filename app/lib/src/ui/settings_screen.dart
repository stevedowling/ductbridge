import 'package:material_ui/material_ui.dart';

import '../api/client.dart' show Via;
import '../state/admin.dart';
import '../state/controller.dart';
import '../state/store.dart';
import 'admin_widgets.dart';
import 'auto_screen.dart';
import 'dampers_screen.dart';
import 'sensors_screen.dart';
import 'status_screen.dart';
import 'tuning_screens.dart';
import 'zone_card.dart' show showRenameDialog;

class SettingsScreen extends StatelessWidget {
  const SettingsScreen({
    super.key,
    required this.settings,
    required this.controller,
    required this.admin,
    required this.onEditHome,
    required this.onEditRemote,
    required this.onForget,
  });

  final ConnectionSettings settings;
  final AirconController controller;
  final DuctbridgeAdmin admin;
  final VoidCallback onEditHome;
  final VoidCallback onEditRemote;

  /// Forgets both connections; returns an error message, or null.
  final Future<String?> Function() onForget;

  @override
  Widget build(BuildContext context) {
    final text = Theme.of(context).textTheme;
    return Scaffold(
      appBar: AppBar(title: const Text('Settings')),
      body: ListenableBuilder(
        listenable: Listenable.merge([controller, admin]),
        builder: (context, _) {
          final data = controller.data;
          final info = data?.aircon.info;
          void open(Widget screen) =>
              Navigator.of(context)
                  .push(MaterialPageRoute<void>(builder: (_) => screen));
          return ListView(
            children: [
              _Header('Connection'),
              ListTile(
                leading: const Icon(Icons.router_outlined),
                title: const Text('Home address'),
                subtitle: Text(
                  settings.home?.label ?? 'Not set up: always remote',
                ),
                trailing: const Icon(Icons.chevron_right),
                onTap: onEditHome,
              ),
              ListTile(
                leading: const Icon(Icons.cloud_outlined),
                title: const Text('Remote access'),
                subtitle: Text(
                  settings.remote == null
                      ? 'Not set up: home network or VPN only'
                      : 'Cloudflare Access · ${settings.remote!.label}',
                ),
                trailing: const Icon(Icons.chevron_right),
                onTap: onEditRemote,
              ),
              ListTile(
                leading: Icon(
                  controller.via == Via.remote
                      ? Icons.cloud_done_outlined
                      : Icons.home_outlined,
                ),
                title: const Text('Connected'),
                subtitle: Text(switch (controller.via) {
                  Via.home => 'Directly, on the home network',
                  Via.remote => 'Through Cloudflare (HTTPS)',
                  null => 'Not yet',
                }),
              ),
              ListTile(
                leading: const Icon(Icons.key_outlined),
                title: const Text('ductbridge login'),
                subtitle: Text(switch (admin.auth) {
                  AdminAuth.ok =>
                    'Logged in${admin.user == null ? '' : ' as ${admin.user}'}',
                  AdminAuth.off => 'Not needed (login switched off)',
                  AdminAuth.setup => 'Not set up yet: use the web app',
                  AdminAuth.broken => 'ductbridge cannot read its login',
                  _ =>
                    admin.user == null
                        ? 'Needed for the settings below'
                        : 'Saved for ${admin.user}',
                }),
                trailing: const Icon(Icons.chevron_right),
                onTap: () => open(LoginScreen(admin: admin)),
              ),
              if (data != null && info != null) ...[
                _Header('System'),
                ListTile(
                  leading: const Icon(Icons.home_work_outlined),
                  title: const Text('System name'),
                  subtitle: Text(data.name),
                  enabled: controller.canControl,
                  onTap: () async {
                    final n = await showRenameDialog(
                      context,
                      'Rename system',
                      data.name,
                    );
                    if (n != null) controller.renameSystem(n);
                  },
                ),
                ListTile(
                  leading: const Icon(Icons.info_outline),
                  title: const Text('Status'),
                  subtitle: const Text('Versions, firmware, activation'),
                  trailing: const Icon(Icons.chevron_right),
                  onTap: () =>
                      open(StatusScreen(controller: controller, admin: admin)),
                ),
                ListTile(
                  leading: const Icon(Icons.sensors),
                  title: const Text('Sensors'),
                  subtitle: const Text('Signal, battery, recent events'),
                  trailing: const Icon(Icons.chevron_right),
                  onTap: () =>
                      open(SensorsScreen(controller: controller, admin: admin)),
                ),
                ListTile(
                  leading: const Icon(Icons.autorenew),
                  title: const Text('Auto mode and fan'),
                  subtitle: Text(
                    'Auto mode: ${info.myAuto == true ? 'room sensors' : 'unit decides'}'
                    ' · fan: ${info.smartFanEnabled == true ? 'room sensors' : 'unit decides'}',
                  ),
                  trailing: const Icon(Icons.chevron_right),
                  onTap: () =>
                      open(AutoScreen(controller: controller, admin: admin)),
                ),
                _Header('ductbridge settings'),
                if (info.quietNight != null)
                  ListTile(
                    leading: const Icon(Icons.bedtime_outlined),
                    title: const Text('Quiet night'),
                    subtitle: const Text('Window, night mode, rooms'),
                    trailing: _lock(admin),
                    onTap: () => open(
                      QuietNightScreen(admin: admin, zones: data.aircon.zones),
                    ),
                  ),
                ListTile(
                  leading: const Icon(Icons.air),
                  title: const Text('Auto fan tuning'),
                  subtitle: const Text('How the speed is picked'),
                  trailing: _lock(admin),
                  onTap: () => open(
                    SmartFanScreen(admin: admin, zones: data.aircon.zones),
                  ),
                ),
                ListTile(
                  leading: const Icon(Icons.tune),
                  title: const Text('Zone balancing'),
                  subtitle: const Text('Damper limits (installer setting)'),
                  trailing: _lock(admin),
                  onTap: () =>
                      open(DampersScreen(controller: controller, admin: admin)),
                ),
                _Header('Aircon'),
                ListTile(
                  leading: const Icon(Icons.edit_outlined),
                  title: const Text('Name'),
                  subtitle: Text(info.name),
                  enabled: controller.canControl,
                  onTap: () async {
                    final n = await showRenameDialog(
                      context,
                      'Rename aircon',
                      info.name,
                    );
                    if (n != null) controller.renameAircon(n);
                  },
                ),
                ListTile(
                  leading: const Icon(Icons.info_outline),
                  title: const Text('Zones'),
                  subtitle: const Text('Long-press a zone to rename it'),
                ),
              ],
              _Header('This device'),
              ListTile(
                leading: Icon(
                  Icons.logout,
                  color: Theme.of(context).colorScheme.error,
                ),
                title: const Text('Forget this ductbridge'),
                onTap: () async {
                  final ok = await showDialog<bool>(
                    context: context,
                    builder: (context) => AlertDialog(
                      title: const Text('Forget this ductbridge?'),
                      content: const Text(
                        'The app will ask for an address again. Nothing '
                        'changes on ductbridge.',
                      ),
                      actions: [
                        TextButton(
                          onPressed: () => Navigator.pop(context, false),
                          child: const Text('Cancel'),
                        ),
                        FilledButton(
                          onPressed: () => Navigator.pop(context, true),
                          child: const Text('Forget'),
                        ),
                      ],
                    ),
                  );
                  if (ok != true) return;
                  final error = await onForget();
                  if (error != null && context.mounted) {
                    ScaffoldMessenger.of(context)
                        .showSnackBar(SnackBar(content: Text(error)));
                  }
                },
              ),
              Padding(
                padding: const EdgeInsets.all(16),
                child: Text(
                  'ductbridge is not affiliated with the maker of your '
                  'air-conditioning system.',
                  style: text.bodySmall,
                ),
              ),
            ],
          );
        },
      ),
    );
  }
}

/// A lock while ductbridge's login is still needed, else a chevron.
/// A lock unless the settings can be used (or a saved login, not yet
/// checked, probably can).
Widget _lock(DuctbridgeAdmin admin) => Icon(
  admin.ready ||
          ((admin.auth == AdminAuth.unknown ||
                  admin.auth == AdminAuth.failed) &&
              admin.user != null)
      ? Icons.chevron_right
      : Icons.lock_outline,
);

class _Header extends StatelessWidget {
  const _Header(this.title);

  final String title;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 24, 16, 8),
      child: Text(
        title,
        style: Theme.of(context).textTheme.titleSmall
            ?.copyWith(color: Theme.of(context).colorScheme.primary),
      ),
    );
  }
}
