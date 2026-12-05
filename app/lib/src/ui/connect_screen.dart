import 'package:material_ui/material_ui.dart';

import '../api/client.dart';
import '../api/endpoint.dart';

/// Makes a client for an endpoint (injected so tests need no network).
typedef ClientFactory = DuctbridgeClient Function(
  Endpoint e, {
  Duration timeout,
});

/// Asks for ductbridge's address and checks it answers before saving.
class ConnectScreen extends StatefulWidget {
  const ConnectScreen({
    super.key,
    required this.clientFactory,
    required this.onConnected,
    this.initial,
    this.resolve = systemResolver,
    this.onUseRemote,
  });

  final ClientFactory clientFactory;
  final ValueChanged<LocalEndpoint> onConnected;
  final LocalEndpoint? initial;
  final Resolver resolve;

  /// Shown as "Away from home?" when set.
  final VoidCallback? onUseRemote;

  @override
  State<ConnectScreen> createState() => _ConnectScreenState();
}

class _ConnectScreenState extends State<ConnectScreen> {
  late final TextEditingController _address = TextEditingController(
    text: widget.initial?.label ?? '',
  );
  String? _error;
  bool _busy = false;

  @override
  void dispose() {
    _address.dispose();
    super.dispose();
  }

  Future<void> _connect() async {
    if (_busy) return;
    final parsed = parseAddress(_address.text);
    final e = parsed.endpoint;
    if (e == null) {
      setState(() => _error = parsed.error);
      return;
    }
    setState(() {
      _busy = true;
      _error = null;
    });
    String? error = await checkPrivate(e, resolve: widget.resolve);
    if (error == null) {
      final client = widget.clientFactory(e);
      try {
        await client.fetchSystem();
      } on NotReadyException {
        // It is ductbridge; it just has not finished starting.
      } on UnreachableException {
        error =
            'No answer from ${e.label}. Check the address, that ductbridge '
            'is running, and that this device is on your home network.';
      } on ApiException catch (x) {
        error = x.message;
      } finally {
        client.close();
      }
    }
    if (!mounted) return;
    setState(() {
      _busy = false;
      _error = error;
    });
    if (error == null) widget.onConnected(e);
  }

  @override
  Widget build(BuildContext context) {
    final text = Theme.of(context).textTheme;
    final scheme = Theme.of(context).colorScheme;
    return Scaffold(
      appBar: Navigator.canPop(context) ? AppBar() : null,
      body: SafeArea(
        child: Center(
          child: SingleChildScrollView(
            padding: const EdgeInsets.all(24),
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 440),
              child: AutofillGroup(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Icon(Icons.hvac_rounded, size: 56, color: scheme.primary),
                    const SizedBox(height: 16),
                    Text(
                      'Connect to ductbridge',
                      textAlign: TextAlign.center,
                      style: text.headlineSmall,
                    ),
                    const SizedBox(height: 8),
                    Text(
                      'Enter the address of the Raspberry Pi running '
                      'ductbridge. This works on your home network or over '
                      'a VPN into it.',
                      textAlign: TextAlign.center,
                      style: text.bodyMedium?.copyWith(
                        color: scheme.onSurfaceVariant,
                      ),
                    ),
                    const SizedBox(height: 32),
                    TextField(
                      controller: _address,
                      enabled: !_busy,
                      autofocus: widget.initial == null,
                      autocorrect: false,
                      enableSuggestions: false,
                      keyboardType: TextInputType.url,
                      textInputAction: TextInputAction.go,
                      decoration: InputDecoration(
                        labelText: 'Address',
                        hintText: '192.168.1.20 or ductbridge.local',
                        helperText: 'Port 2025 unless you add another',
                        errorText: _error,
                        errorMaxLines: 4,
                        border: const OutlineInputBorder(),
                        prefixIcon: const Icon(Icons.router_outlined),
                      ),
                      onSubmitted: (_) => _connect(),
                    ),
                    const SizedBox(height: 24),
                    FilledButton(
                      onPressed: _busy ? null : _connect,
                      style: FilledButton.styleFrom(
                        minimumSize: const Size.fromHeight(52),
                      ),
                      child: _busy
                          ? const SizedBox.square(
                              dimension: 22,
                              child: CircularProgressIndicator(
                                strokeWidth: 2.5,
                              ),
                            )
                          : const Text('Connect'),
                    ),
                    if (widget.onUseRemote != null) ...[
                      const SizedBox(height: 16),
                      TextButton.icon(
                        onPressed: _busy ? null : widget.onUseRemote,
                        icon: const Icon(Icons.cloud_outlined),
                        label: const Text(
                          'Away from home? Set up remote access',
                        ),
                      ),
                    ],
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
