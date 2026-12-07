import 'package:material_ui/material_ui.dart';

import 'api/client.dart';
import 'api/endpoint.dart';
import 'api/failover.dart';
import 'state/admin.dart';
import 'state/controller.dart';
import 'state/store.dart';
import 'ui/connect_screen.dart';
import 'ui/home_screen.dart';
import 'ui/remote_screen.dart';
import 'ui/settings_screen.dart';
import 'ui/theme.dart';

DuctbridgeClient defaultClient(
  Endpoint e, {
  Duration timeout = const Duration(seconds: 8),
}) => DuctbridgeClient(e, timeout: timeout);

/// How long to wait for ductbridge at home before trying remote, when both
/// are set up. Short, so leaving home is noticed quickly.
const homeTimeoutWithRemote = Duration(seconds: 3);

/// The API for [s]: direct, remote, or home first with remote as fallback.
AirconApi apiFor(ConnectionSettings s, ClientFactory make) {
  final home = s.home;
  final remote = s.remote;
  if (home != null && remote != null) {
    return FailoverClient(
      home: make(home, timeout: homeTimeoutWithRemote),
      remote: make(remote),
    );
  }
  return make((home ?? remote)!);
}

class DuctbridgeApp extends StatefulWidget {
  const DuctbridgeApp({
    super.key,
    required this.store,
    this.clientFactory = defaultClient,
    this.resolve = systemResolver,
  });

  final SettingsStore store;
  final ClientFactory clientFactory;
  final Resolver resolve;

  @override
  State<DuctbridgeApp> createState() => _DuctbridgeAppState();
}

class _DuctbridgeAppState extends State<DuctbridgeApp> {
  final _navigator = GlobalKey<NavigatorState>();
  bool _loaded = false;
  ConnectionSettings _settings = const ConnectionSettings();
  AirconController? _controller;
  DuctbridgeAdmin? _admin;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    ConnectionSettings s;
    try {
      s = await widget.store.load();
    } on Object {
      // Unreadable settings: start over rather than hang on a blank screen.
      s = const ConnectionSettings();
    }
    if (!mounted) return;
    setState(() {
      _loaded = true;
      _use(s);
    });
  }

  @override
  void dispose() {
    _controller?.dispose();
    _admin?.dispose();
    super.dispose();
  }

  void _use(ConnectionSettings s) {
    _controller?.dispose();
    _admin?.dispose();
    _settings = s;
    final api = s.isEmpty ? null : apiFor(s, widget.clientFactory);
    _controller = api == null ? null : AirconController(api);
    _admin = api == null
        ? null
        : DuctbridgeAdmin(api, widget.store, addresses: addressesOf(s));
  }

  void _apply(ConnectionSettings s) {
    if (!mounted) return;
    setState(() => _use(s));
    _navigator.currentState?.popUntil((r) => r.isFirst);
  }

  /// Before the saved ductbridge login is used with a new address [e]
  /// (a renamed Pi, a new IP, another tunnel... or another system), asks
  /// whether to keep it there. Returns an error if the login could not be
  /// forgotten (then [e] is not saved), else null.
  Future<String?> _confirmLogin(Endpoint e) async {
    Login? login;
    try {
      login = await widget.store.loadLogin();
    } on Object {
      return null;
    }
    final address = addressOf(e);
    if (login == null || !loginNeedsConfirm(login, _settings, address)) {
      return null;
    }
    final context = _navigator.currentContext;
    final keep = context == null || !context.mounted
        ? true
        : await showDialog<bool>(
                context: context,
                builder: (c) => AlertDialog(
                  title: const Text('Keep the ductbridge login?'),
                  content: Text(
                    'You have a saved ductbridge login for ${login!.user}. '
                    'Use it with $address too? Choose Forget if this is a '
                    'different system.',
                  ),
                  actions: [
                    TextButton(
                      onPressed: () => Navigator.of(c).pop(false),
                      child: const Text('Forget'),
                    ),
                    FilledButton(
                      onPressed: () => Navigator.of(c).pop(true),
                      child: const Text('Keep'),
                    ),
                  ],
                ),
              ) ??
              true;
    if (keep) {
      final known = login.at.isEmpty ? addressesOf(_settings) : login.at;
      try {
        await widget.store.saveLogin(login.withAddresses({...known, address}));
      } on SecretStoreException {
        // Not recorded: asked again next time.
      }
      return null;
    }
    final admin = _admin;
    if (admin != null) return admin.logOut();
    try {
      await widget.store.saveLogin(null);
    } on SecretStoreException catch (x) {
      return x.message;
    }
    return null;
  }

  Future<void> _saveHome(LocalEndpoint e) async {
    final error = await _confirmLogin(e);
    if (error != null) {
      final context = _navigator.currentContext;
      if (context != null && context.mounted) {
        ScaffoldMessenger.maybeOf(context)
            ?.showSnackBar(SnackBar(content: Text(error)));
      }
      return;
    }
    await widget.store.saveHome(e);
    _apply(_settings.withHome(e));
  }

  Future<String?> _saveRemote(AccessEndpoint e) async {
    final error = await _confirmLogin(e);
    if (error != null) return error;
    try {
      await widget.store.saveRemote(e);
    } on SecretStoreException catch (x) {
      return x.message;
    }
    _apply(_settings.withRemote(e));
    return null;
  }

  Future<String?> _removeRemote() async {
    try {
      await widget.store.saveRemote(null);
    } on SecretStoreException catch (x) {
      return x.message;
    }
    _apply(_settings.withRemote(null));
    return null;
  }

  Future<String?> _forget() async {
    // Forgets the login and ends ductbridge's session too (best effort,
    // 2 s at most), while the session cookie is still known.
    await _admin?.logOut();
    try {
      await widget.store.saveRemote(null);
      await widget.store.saveLogin(null);
    } on SecretStoreException catch (x) {
      return x.message;
    }
    await widget.store.saveHome(null);
    _apply(const ConnectionSettings());
    return null;
  }

  void _push(WidgetBuilder b) =>
      _navigator.currentState?.push(MaterialPageRoute<void>(builder: b));

  void _openHome() => _push(
    (_) => ConnectScreen(
      initial: _settings.home,
      clientFactory: widget.clientFactory,
      resolve: widget.resolve,
      onConnected: _saveHome,
    ),
  );

  void _openRemote() => _push(
    (_) => RemoteScreen(
      initial: _settings.remote,
      clientFactory: widget.clientFactory,
      onSave: _saveRemote,
      // Removing the only connection would leave nothing to talk to: use
      // "Forget" for that.
      onRemove: _settings.remote != null && _settings.home != null
          ? _removeRemote
          : null,
    ),
  );

  void _openSettings() {
    final c = _controller;
    final a = _admin;
    if (c == null || a == null) return;
    _push(
      (_) => SettingsScreen(
        settings: _settings,
        controller: c,
        admin: a,
        onForget: _forget,
        onEditHome: _openHome,
        onEditRemote: _openRemote,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final Widget home;
    final c = _controller;
    if (!_loaded) {
      home = const Scaffold();
    } else if (c == null) {
      home = ConnectScreen(
        clientFactory: widget.clientFactory,
        resolve: widget.resolve,
        onConnected: _saveHome,
        onUseRemote: _openRemote,
      );
    } else {
      home = HomeScreen(
        key: ObjectKey(c),
        controller: c,
        onOpenSettings: _openSettings,
      );
    }
    return MaterialApp(
      navigatorKey: _navigator,
      title: 'ductbridge',
      debugShowCheckedModeBanner: false,
      theme: buildTheme(Brightness.light),
      darkTheme: buildTheme(Brightness.dark),
      home: home,
    );
  }
}
