import 'package:material_ui/material_ui.dart';

import '../api/endpoint.dart';
import '../state/controller.dart';
import 'zone_card.dart' show showRenameDialog;

class SettingsScreen extends StatelessWidget {
  const SettingsScreen({
    super.key,
    required this.endpoint,
    required this.controller,
    required this.onChangeAddress,
    required this.onForget,
  });

  final Endpoint endpoint;
  final AirconController controller;
  final VoidCallback onChangeAddress;
  final VoidCallback onForget;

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
                title: const Text('ductbridge address'),
                subtitle: Text(endpoint.label),
                trailing: const Icon(Icons.chevron_right),
                onTap: onChangeAddress,
              ),
              const ListTile(
                leading: Icon(Icons.lock_outline),
                title: Text('Direct connection'),
                subtitle: Text(
                  'Home network or VPN only. Remote access through '
                  'Cloudflare Access is planned.',
                ),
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
                  if (ok == true) onForget();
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
