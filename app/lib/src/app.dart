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
    _admin = api == null ? null : DuctbridgeAdmin(api, widget.store);
  }

  void _apply(ConnectionSettings s) {
    if (!mounted) return;
    setState(() => _use(s));
    _navigator.currentState?.popUntil((r) => r.isFirst);
  }

  /// Another ductbridge (not just a new token): the saved login belongs to
  /// the old one, so it is forgotten (and its session ended) rather than
  /// sent to the new address.
  Future<void> _replacing({LocalEndpoint? home, AccessEndpoint? remote}) async {
    if (replacesDuctbridge(_settings, home: home, remote: remote)) {
      await _admin?.logOut();
    }
  }

  Future<void> _saveHome(LocalEndpoint e) async {
    await _replacing(home: e);
    await widget.store.saveHome(e);
    _apply(_settings.withHome(e));
  }

  Future<String?> _saveRemote(AccessEndpoint e) async {
    await _replacing(remote: e);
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

/// Whether saving [home] or [remote] over [s] points the app at another
/// address (a new token for the same origin does not count; nor does a
/// first address, which the user is just adding).
bool replacesDuctbridge(
  ConnectionSettings s, {
  LocalEndpoint? home,
  AccessEndpoint? remote,
}) =>
    (home != null && s.home != null && home != s.home) ||
    (remote != null && s.remote != null && remote.origin != s.remote!.origin);
