import 'package:material_ui/material_ui.dart';

import '../state/admin.dart';
import '../state/controller.dart';

/// Settings → Status: what the control box reports (from `getSystemData`,
/// no login needed) and, when logged in, ductbridge's own status
/// (`/ductbridge/status`: version, transport, session phase, unit id).
class StatusScreen extends StatefulWidget {
  const StatusScreen({
    super.key,
    required this.controller,
    required this.admin,
  });

  final AirconController controller;
  final DuctbridgeAdmin admin;

  @override
  State<StatusScreen> createState() => _StatusScreenState();
}

class _StatusScreenState extends State<StatusScreen> {
  Map<String, Object?>? _status;
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    final a = widget.admin;
    if (a.auth == AdminAuth.unknown || a.auth == AdminAuth.failed) {
      await a.check();
    }
    if (!a.ready) {
      if (mounted) setState(() => _error = a.message ?? needLoginText);
      return;
    }
    try {
      final s = await a.status();
      if (mounted) setState(() => _status = s);
    } on Object catch (e) {
      if (mounted) setState(() => _error = '$e');
    }
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Scaffold(
      appBar: AppBar(title: const Text('Status')),
      body: ListenableBuilder(
        listenable: widget.controller,
        builder: (context, _) {
          final d = widget.controller.data;
          if (d == null) {
            return const Center(child: CircularProgressIndicator());
          }
          final i = d.aircon.info;
          final s = _status;
          final activation = i.activation;
          return ListView(
            children: [
              if (activation != null && activation != 'noCode')
                ListTile(
                  leading: Icon(Icons.warning_amber, color: scheme.error),
                  title: Text(
                    'Activation: ${activation == 'expired' ? 'expired' : 'code enabled'}',
                    style: TextStyle(color: scheme.error),
                  ),
                  subtitle: const Text(
                    'The control box has an activation (lock) code set. '
                    'Contact the installer before it locks the system.',
                  ),
                ),
              _Row('ductbridge version', s?['version'] as String? ?? _error),
              _Row('Control box firmware', i.cbFirmware),
              _Row('Unit type', i.unitType?.toString()),
              _Row('Activation', activation),
              _Row('System ID (wireless)', i.rfSysId?.toString()),
              _Row('Zones', '${i.zoneCount ?? d.aircon.zones.length}'),
              _Row(
                'Constant zones',
                i.constantZones.isEmpty ? 'None' : i.constantZones.join(', '),
              ),
              _Row('Error code', i.errorCode.isEmpty ? 'None' : i.errorCode),
              _Row('Tablet revision reported to apps', d.myAppRev),
              if (s != null) ...[
                const Divider(),
                _Row('Transport', switch (s['transport']) {
                  'legacy-xml' => 'Older control box (XML)',
                  'register' => 'Newer control box (registers)',
                  final t => '$t',
                }),
                _Row('Session', '${s['phase'] ?? 'not connected'}'),
                _Row('Mode', '${s['mode']}'),
                _Row('Unit id', s['unit'] as String?),
              ],
            ],
          );
        },
      ),
    );
  }
}

class _Row extends StatelessWidget {
  const _Row(this.label, this.value);

  final String label;
  final String? value;

  @override
  Widget build(BuildContext context) =>
      ListTile(title: Text(label), subtitle: Text(value ?? 'Not reported'));
}
