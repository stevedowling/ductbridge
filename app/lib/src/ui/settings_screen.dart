import 'package:material_ui/material_ui.dart';

import '../api/client.dart' show Via;
import '../state/controller.dart';
import '../state/store.dart';
import 'zone_card.dart' show showRenameDialog;

class SettingsScreen extends StatelessWidget {
  const SettingsScreen({
    super.key,
    required this.settings,
    required this.controller,
    required this.onEditHome,
    required this.onEditRemote,
    required this.onForget,
  });

  final ConnectionSettings settings;
  final AirconController controller;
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
        listenable: controller,
        builder: (context, _) {
          final info = controller.data?.aircon.info;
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
              if (info != null) ...[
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
