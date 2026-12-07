import 'dart:async';

import 'package:flutter/foundation.dart';

import '../api/client.dart';
import 'store.dart';

/// Where ductbridge's own login stands, as far as the app knows.
enum AdminAuth {
  /// Not asked yet.
  unknown,

  /// ductbridge has no login (`web_auth = off`): its settings are open.
  off,

  /// No login is set up on ductbridge yet: that is done in its web app.
  setup,

  /// A login exists but the app has none saved, or it was refused.
  loggedOut,

  /// Logged in.
  ok,

  /// ductbridge cannot read its login file.
  broken,

  /// Asking failed (unreachable, unexpected reply): not a login problem.
  failed,
}

/// What screens show instead of failing when the login is needed.
const needLoginText = 'Log in to ductbridge to change this';

/// ductbridge's own settings (`/ductbridge/...`: MySleep\$aver, MyFan
/// tuning, damper limits, sensor diagnostics, status), which sit behind
/// the login of ductbridge's web app.
///
/// The username and password are kept in the platform keystore
/// ([SettingsStore.loadLogin]) with the session cookie, which is reused
/// across app starts. A request answered "log in" logs in again with the
/// saved login and is retried once. A refused saved login is not tried
/// again until the user logs in (each failure counts towards ductbridge's
/// lockout, which would also lock out the web app). The same login works
/// over either connection.
class DuctbridgeAdmin extends ChangeNotifier {
  DuctbridgeAdmin(this.api, this.store, {this.addresses = const {}}) {
    // Loaded at once (no network), so Settings can show the saved login.
    unawaited(_loadLogin());
  }

  final AirconApi api;
  final SettingsStore store;

  /// The connection's addresses ([addressOf]), kept with a new login.
  final Set<String> addresses;

  AdminAuth _auth = AdminAuth.unknown;
  Login? _login;
  Future<void>? _loading;
  String? _cookie;
  String? _message;
  bool _refused = false;
  bool _disposed = false;

  /// A check or re-login in progress: callers meanwhile share it, so only
  /// one login goes out (each failure counts towards ductbridge's lockout).
  Future<void>? _checking;
  Future<void>? _relogging;

  /// Bumped by [logOut]: a login still on its way when the user logged out
  /// is ended instead of used.
  int _generation = 0;

  /// Whether a login started at [gen] is out of date; if so, its session
  /// [cookie] is ended (best effort).
  bool _stale(int gen, String cookie) {
    if (gen == _generation && !_disposed) return false;
    unawaited(api.ductbridgeLogout(cookie).catchError((Object _) {}));
    return true;
  }

  @override
  void dispose() {
    _disposed = true;
    super.dispose();
  }

  AdminAuth get auth => _auth;

  /// The saved username, if any.
  String? get user => _login?.user;

  /// The username to offer on the login screen: the saved one, or the one
  /// ductbridge last refused.
  String? get lastUser => _login?.user ?? _refusedUser;
  String? _refusedUser;

  /// Why the last login or check failed, in words.
  String? get message => _message;

  /// Whether ductbridge's settings can be used now.
  bool get ready => _auth == AdminAuth.ok || _auth == AdminAuth.off;

  /// Loads the saved login once; concurrent callers wait for the same load.
  Future<void> _loadLogin() => _loading ??= _readLogin();

  Future<void> _readLogin() async {
    try {
      _login = await store.loadLogin();
    } on Object {
      _login = null;
    }
    _cookie ??= _login?.session;
    if (!_disposed && _login != null) notifyListeners();
  }

  void _set(AdminAuth a, [String? message]) {
    _auth = a;
    _message = message;
    if (!_disposed) notifyListeners();
  }

  /// Keeps the new session with the saved login (best effort).
  Future<void> _keepSession() async {
    final l = _login;
    if (l == null || l.session == _cookie) return;
    final updated = l.withSession(_cookie);
    try {
      await store.saveLogin(updated);
      _login = updated;
    } on Object {
      // Not kept: the next start just logs in again.
    }
  }

  /// Asks ductbridge how its login stands, logging in with the saved login
  /// when needed.
  Future<void> check() =>
      _checking ??= _check().whenComplete(() => _checking = null);

  Future<void> _check() async {
    await _loadLogin();
    try {
      final r = await api.ductbridgeGet('/ductbridge/auth', cookie: _cookie);
      final a = r is Map ? r['auth'] : null;
      switch (a) {
        case 'off':
          _set(AdminAuth.off);
        case 'setup':
          _set(AdminAuth.setup, _setupText);
        case 'broken':
          _set(AdminAuth.broken, _brokenText);
        case 'ok':
          _set(AdminAuth.ok);
        case 'login':
          await _relogin();
        default:
          _set(AdminAuth.unknown, 'Unexpected reply from ductbridge');
      }
    } on LoginFailedException catch (e) {
      _set(AdminAuth.loggedOut, e.message);
    } on LoginRequiredException {
      // No saved login, or it was refused: already said so.
    } on ApiException catch (e) {
      _set(AdminAuth.failed, e.message);
    }
  }

  /// Logs in with [user] and [password] and, if ductbridge accepts them,
  /// saves them. Returns an error message, or null.
  Future<String?> logIn(String user, String password) async {
    final gen = _generation;
    await _loadLogin();
    final old = _cookie;
    final String cookie;
    try {
      cookie = await api.ductbridgeLogin(user, password);
    } on ApiException catch (e) {
      return e.message;
    }
    if (_stale(gen, cookie)) return 'Logged out meanwhile';
    _cookie = cookie;
    _refused = false;
    if (old != null && old != _cookie) {
      // The previous session is not needed any more (best effort).
      unawaited(api.ductbridgeLogout(old).catchError((Object _) {}));
    }
    final l = Login(
      user,
      password,
      session: _cookie,
      at: {..._login?.at ?? const <String>{}, ...addresses},
    );
    try {
      await store.saveLogin(l);
    } on SecretStoreException catch (e) {
      // Logged in for now; the login just cannot be kept.
      _login = l;
      _set(AdminAuth.ok);
      return e.message;
    }
    _login = l;
    _set(AdminAuth.ok);
    return null;
  }

  /// Forgets the saved login on this device, then ends the session on
  /// ductbridge (best effort, at most [logoutWait]). Returns an error, or
  /// null.
  Future<String?> logOut() async {
    _generation++;
    await _loadLogin();
    final c = _cookie;
    _cookie = null;
    String? error;
    try {
      await store.saveLogin(null);
      _login = null;
    } on SecretStoreException catch (e) {
      error = e.message;
    }
    _set(AdminAuth.loggedOut);
    if (c != null) {
      try {
        await api.ductbridgeLogout(c).timeout(logoutWait);
      } on Object {
        // Unreachable: the session expires on its own (30 days).
      }
    }
    return error;
  }

  /// How long [logOut] waits for ductbridge.
  static const logoutWait = Duration(seconds: 2);

  /// Logs in again with the saved login. Throws [LoginRequiredException]
  /// when there is none or it is refused.
  Future<void> _relogin() =>
      _relogging ??= _doRelogin().whenComplete(() => _relogging = null);

  Future<void> _doRelogin() async {
    _cookie = null;
    final l = _login;
    if (l == null || _refused) {
      _set(AdminAuth.loggedOut, _refused ? _message : null);
      throw const LoginRequiredException(needLoginText);
    }
    final gen = _generation;
    final String cookie;
    try {
      cookie = await api.ductbridgeLogin(l.user, l.password);
    } on LoginFailedException catch (e) {
      if (!e.wrongLogin) {
        // Locked out for now, or no login set up: try again later.
        _set(AdminAuth.loggedOut, e.message);
        rethrow;
      }
      _refused = true;
      // Forgotten too (only the username kept, for the login screen), so a
      // restart does not try the refused password again.
      _refusedUser = l.user;
      try {
        await store.saveLogin(null);
        _login = null;
      } on Object {
        // Kept: refused again once per start at most.
      }
      _set(
        AdminAuth.loggedOut,
        'ductbridge refused the saved login: $e. Log in again.',
      );
      throw LoginRequiredException(needLoginText);
    }
    if (_stale(gen, cookie)) {
      throw const LoginRequiredException(needLoginText);
    }
    _cookie = cookie;
    _set(AdminAuth.ok);
    await _keepSession();
  }

  /// `GET` [path] (under `/ductbridge/`), logged in.
  Future<Map<String, Object?>> get(
    String path, {
    Map<String, String> query = const {},
    Object? jsonParam,
  }) async {
    await _loadLogin();
    String? sent;
    Future<Object?> send() => api.ductbridgeGet(
      path,
      query: query,
      jsonParam: jsonParam,
      cookie: sent = _cookie,
    );
    if (_cookie == null && _auth != AdminAuth.off && _login != null) {
      await _relogin();
    }
    Object? r;
    try {
      r = await send();
    } on LoginRequiredException {
      if (_auth == AdminAuth.setup) {
        throw const LoginRequiredException(_setupText);
      }
      // Another request may have logged in again meanwhile: then just
      // retry with its session instead of opening yet another.
      if (_cookie == null || _cookie == sent) await _relogin();
      r = await send();
    }
    if (r is! Map<String, Object?>) {
      throw const ProtocolException('Unexpected reply from ductbridge');
    }
    return r;
  }

  /// [get], then checks `ack` (ductbridge's reason on refusal).
  Future<Map<String, Object?>> _ack(
    String path, {
    Map<String, String> query = const {},
    Object? jsonParam,
  }) async {
    final r = await get(path, query: query, jsonParam: jsonParam);
    if (r['ack'] != true) {
      final why = r['reason'];
      throw RefusedException(why is String && why.isNotEmpty ? why : 'Refused');
    }
    return r;
  }

  /// `{"mySleepSaver": {...}, "myFan": {...}, "diagnostics": {...}}`.
  Future<Map<String, Object?>> settings() => get('/ductbridge/settings');

  /// Merges [patch] into the settings; returns them as stored.
  Future<Map<String, Object?>> setSettings(Map<String, Object?> patch) async {
    final r = await _ack('/ductbridge/setSettings', jsonParam: patch);
    final s = r['settings'];
    return s is Map<String, Object?> ? s : await settings();
  }

  /// Asks for zone [zone]'s damper limits; the box reports them later.
  Future<void> setDampers(int zone, int min, int max) => _ack(
    '/ductbridge/setDampers',
    query: {'zone': '$zone', 'min': '$min', 'max': '$max'},
  );

  Future<Map<String, Object?>> diagnostics() => get('/ductbridge/diagnostics');

  Future<Map<String, Object?>> status() => get('/ductbridge/status');
}

const _setupText =
    'No ductbridge login is set up yet. Set one up in ductbridge\'s web '
    'app (http://<address>:2025/ductbridge/), then log in here.';

const _brokenText =
    'ductbridge cannot read its login file. Delete it on the Pi and set '
    'the login up again in the web app.';
