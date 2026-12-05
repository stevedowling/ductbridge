import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../api/client.dart';
import '../api/endpoint.dart';
import 'connect_screen.dart' show ClientFactory;

/// Sets up (or removes) remote access through Cloudflare Access.
///
/// "Test and save" calls ductbridge through Cloudflare with the token
/// before saving, so a typo shows up here rather than as a failed poll.
class RemoteScreen extends StatefulWidget {
  const RemoteScreen({
    super.key,
    required this.clientFactory,
    required this.onSave,
    this.initial,
    this.onRemove,
  });

  final ClientFactory clientFactory;

  /// Saves the endpoint; returns an error message, or null on success.
  final Future<String?> Function(AccessEndpoint e) onSave;
  final AccessEndpoint? initial;

  /// Removes remote access; returns an error message, or null on success.
  final Future<String?> Function()? onRemove;

  @override
  State<RemoteScreen> createState() => _RemoteScreenState();
}

class _RemoteScreenState extends State<RemoteScreen> {
  late final _url = TextEditingController(
    text: widget.initial?.origin.toString() ?? '',
  );
  late final _id = TextEditingController(text: widget.initial?.clientId);
  late final _secret = TextEditingController(
    text: widget.initial?.clientSecret,
  );
  Map<String, String> _errors = const {};
  String? _error;
  bool _busy = false;
  bool _showSecret = false;

  @override
  void dispose() {
    _url.dispose();
    _id.dispose();
    _secret.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    if (_busy) return;
    final parsed = parseAccess(
      url: _url.text,
      clientId: _id.text,
      clientSecret: _secret.text,
    );
    final e = parsed.endpoint;
    setState(() {
      _errors = parsed.errors;
      _error = null;
    });
    if (e == null) return;
    setState(() => _busy = true);
    String? error;
    final client = widget.clientFactory(e);
    try {
      await client.fetchSystem();
    } on NotReadyException {
      // Through Cloudflare to ductbridge, which is still starting.
    } on ApiException catch (x) {
      error = x.message;
    } finally {
      client.close();
    }
    // Left the screen while testing: the user gave up, save nothing.
    if (!mounted) return;
    error ??= await widget.onSave(e);
    if (!mounted) return;
    setState(() {
      _busy = false;
      _error = error;
    });
  }

  Future<void> _remove() async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('Remove remote access?'),
        content: const Text(
          'The token is deleted from this device. It stays valid in '
          'Cloudflare until you revoke it there.',
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: const Text('Cancel'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, true),
            child: const Text('Remove'),
          ),
        ],
      ),
    );
    if (ok != true || !mounted) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    final error = await widget.onRemove?.call();
    if (!mounted) return;
    setState(() {
      _busy = false;
      _error = error;
    });
  }

  InputDecoration _field(
    String label,
    String key, {
    String? hint,
    String? helper,
    IconData? icon,
    Widget? suffix,
  }) => InputDecoration(
    labelText: label,
    hintText: hint,
    helperText: helper,
    helperMaxLines: 3,
    errorText: _errors[key],
    errorMaxLines: 3,
    border: const OutlineInputBorder(),
    prefixIcon: icon == null ? null : Icon(icon),
    suffixIcon: suffix,
  );

  @override
  Widget build(BuildContext context) {
    final text = Theme.of(context).textTheme;
    final scheme = Theme.of(context).colorScheme;
    final noCopy = [FilteringTextInputFormatter.deny(RegExp(r'[\r\n]'))];
    return Scaffold(
      appBar: AppBar(title: const Text('Remote access')),
      body: SafeArea(
        child: Center(
          child: SingleChildScrollView(
            padding: const EdgeInsets.all(24),
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 480),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Text(
                    'Reach ductbridge from anywhere through a Cloudflare '
                    'Tunnel protected by Cloudflare Access. Create a service '
                    'token in Cloudflare Zero Trust and allow it with a '
                    'Service Auth policy (see INSTALL.md on the Pi side). At '
                    'home the app still talks to ductbridge directly.',
                    style: text.bodyMedium?.copyWith(
                      color: scheme.onSurfaceVariant,
                    ),
                  ),
                  const SizedBox(height: 24),
                  TextField(
                    controller: _url,
                    enabled: !_busy,
                    autocorrect: false,
                    enableSuggestions: false,
                    keyboardType: TextInputType.url,
                    inputFormatters: noCopy,
                    decoration: _field(
                      'Address',
                      'url',
                      hint: 'https://aircon.example.com',
                      icon: Icons.public,
                    ),
                  ),
                  const SizedBox(height: 16),
                  TextField(
                    controller: _id,
                    enabled: !_busy,
                    autocorrect: false,
                    enableSuggestions: false,
                    inputFormatters: noCopy,
                    decoration: _field(
                      'Client ID',
                      'id',
                      hint: '….access',
                      icon: Icons.badge_outlined,
                    ),
                  ),
                  const SizedBox(height: 16),
                  TextField(
                    controller: _secret,
                    enabled: !_busy,
                    autocorrect: false,
                    enableSuggestions: false,
                    obscureText: !_showSecret,
                    inputFormatters: noCopy,
                    decoration: _field(
                      'Client Secret',
                      'secret',
                      helper:
                          'Kept in this device\'s secure storage and only '
                          'sent to the address above, over HTTPS.',
                      icon: Icons.key_outlined,
                      suffix: IconButton(
                        tooltip: _showSecret ? 'Hide secret' : 'Show secret',
                        icon: Icon(
                          _showSecret ? Icons.visibility_off : Icons.visibility,
                        ),
                        onPressed: () =>
                            setState(() => _showSecret = !_showSecret),
                      ),
                    ),
                    onSubmitted: (_) => _save(),
                  ),
                  if (_error != null) ...[
                    const SizedBox(height: 16),
                    Text(_error!, style: TextStyle(color: scheme.error)),
                  ],
                  const SizedBox(height: 24),
                  FilledButton(
                    onPressed: _busy ? null : _save,
                    style: FilledButton.styleFrom(
                      minimumSize: const Size.fromHeight(52),
                    ),
                    child: _busy
                        ? const SizedBox.square(
                            dimension: 22,
                            child: CircularProgressIndicator(strokeWidth: 2.5),
                          )
                        : const Text('Test and save'),
                  ),
                  if (widget.onRemove != null) ...[
                    const SizedBox(height: 8),
                    TextButton(
                      onPressed: _busy ? null : _remove,
                      style: TextButton.styleFrom(
                        foregroundColor: scheme.error,
                      ),
                      child: const Text('Remove remote access'),
                    ),
                  ],
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}
