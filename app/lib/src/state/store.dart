import 'dart:convert';

import 'package:flutter/foundation.dart' show setEquals;

import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:shared_preferences/shared_preferences.dart';

import '../api/client.dart' show sessionCookie;
import '../api/endpoint.dart';

/// How to reach ductbridge: directly at home, through Cloudflare Access,
/// or both (the app then picks per request; see `FailoverClient`).
class ConnectionSettings {
  const ConnectionSettings({this.home, this.remote});

  final LocalEndpoint? home;
  final AccessEndpoint? remote;

  bool get isEmpty => home == null && remote == null;

  ConnectionSettings withHome(LocalEndpoint? e) =>
      ConnectionSettings(home: e, remote: remote);

  ConnectionSettings withRemote(AccessEndpoint? e) =>
      ConnectionSettings(home: home, remote: e);

  @override
  bool operator ==(Object other) =>
      other is ConnectionSettings &&
      other.home == home &&
      other.remote == remote;

  @override
  int get hashCode => Object.hash(home, remote);
}

/// Thrown when the platform keystore cannot store the service token (on
/// Linux: no Secret Service, e.g. no GNOME Keyring or KWallet running).
class SecretStoreException implements Exception {
  const SecretStoreException(this.message);
  final String message;

  @override
  String toString() => message;
}

/// Somewhere to keep secrets: the platform keystore in the app, memory in
/// tests.
abstract interface class SecretStore {
  Future<String?> read(String key);
  Future<void> write(String key, String value);
  Future<void> delete(String key);
}

/// Keychain (iOS, this device only, never synced), Android Keystore-backed
/// storage, or the Secret Service (libsecret) on Linux.
class PlatformSecretStore implements SecretStore {
  const PlatformSecretStore();

  static const _storage = FlutterSecureStorage(
    iOptions: IOSOptions(
      accessibility: KeychainAccessibility.unlocked_this_device,
    ),
  );

  @override
  Future<String?> read(String key) => _storage.read(key: key);

  @override
  Future<void> write(String key, String value) =>
      _storage.write(key: key, value: value);

  @override
  Future<void> delete(String key) => _storage.delete(key: key);
}

class MemorySecretStore implements SecretStore {
  final Map<String, String> values = {};
  bool broken = false;

  @override
  Future<String?> read(String key) async => values[key];

  @override
  Future<void> write(String key, String value) async {
    if (broken) throw StateError('no keyring');
    values[key] = value;
  }

  @override
  Future<void> delete(String key) async {
    if (broken) throw StateError('no keyring');
    values.remove(key);
  }
}

/// ductbridge's own login (the web app's), for its settings, and the
/// session cookie it last gave (reused across app starts, so the app does
/// not open a new session on ductbridge each time).
class Login {
  const Login(this.user, this.password, {this.session, this.at = const {}});
  final String user;
  final String password;

  /// `ductbridge_session=…`, or null.
  final String? session;

  /// The addresses ([addressOf]) the user has used this login with. Saving
  /// a new address asks before the login is sent there. Empty for a login
  /// saved before this was kept: then it counts for the current addresses.
  final Set<String> at;

  Login withSession(String? s) => Login(user, password, session: s, at: at);

  Login withAddresses(Iterable<String> more) =>
      Login(user, password, session: session, at: {...at, ...more});

  @override
  bool operator ==(Object other) =>
      other is Login &&
      other.user == user &&
      other.password == password &&
      other.session == session &&
      setEquals(other.at, at);

  @override
  int get hashCode =>
      Object.hash(user, password, session, Object.hashAllUnordered(at));
}

/// How a saved login remembers an address: the home's host and port, or
/// the remote's origin.
String addressOf(Endpoint e) => e is AccessEndpoint ? '${e.origin}' : e.label;

/// The addresses of [s].
Set<String> addressesOf(ConnectionSettings s) => {
  if (s.home case final h?) addressOf(h),
  if (s.remote case final r?) addressOf(r),
};

/// Whether to ask before [login] is used with [address] (the user has not
/// used it there). A login saved without addresses counts for [current].
bool loginNeedsConfirm(
  Login? login,
  ConnectionSettings current,
  String address,
) {
  if (login == null) return false;
  final known = login.at.isEmpty ? addressesOf(current) : login.at;
  return !known.contains(address);
}

/// Remembers [ConnectionSettings].
///
/// The home address and the remote URL are plain preferences. The service
/// token (Client ID and Secret) is only ever in the [SecretStore].
abstract interface class SettingsStore {
  Future<ConnectionSettings> load();
  Future<void> saveHome(LocalEndpoint? e);

  /// Throws [SecretStoreException] if the token cannot be stored.
  Future<void> saveRemote(AccessEndpoint? e);

  /// ductbridge's login, kept only in the keystore; null if none (or the
  /// keystore cannot be read).
  Future<Login?> loadLogin();

  /// Throws [SecretStoreException] if the keystore refuses.
  Future<void> saveLogin(Login? l);
}

class PrefsSettingsStore implements SettingsStore {
  PrefsSettingsStore({SharedPreferencesAsync? prefs, SecretStore? secrets})
    : _prefs = prefs ?? SharedPreferencesAsync(),
      _secrets = secrets ?? const PlatformSecretStore();

  // v1 stored the home address under this key; kept as is.
  static const _homeKey = 'endpoint.v1';
  static const _remoteKey = 'remote.v1';
  static const _tokenKey = 'remote.token.v1';
  static const _loginKey = 'ductbridge.login.v1';

  final SharedPreferencesAsync _prefs;
  final SecretStore _secrets;

  @override
  Future<ConnectionSettings> load() async {
    LocalEndpoint? home;
    final h = await _prefs.getString(_homeKey);
    if (h != null) home = LocalEndpoint.fromJson(_decode(h));
    // Anything unexpected in storage means "not set up", never a crash.

    AccessEndpoint? remote;
    final r = await _prefs.getString(_remoteKey);
    if (r != null) {
      final saved = _decode(r);
      final url = saved is Map ? saved['url'] : null;
      String? token;
      try {
        token = await _secrets.read(_tokenKey);
      } on Object {
        token = null;
      }
      final t = _decode(token ?? '');
      if (url is String && t is Map) {
        final id = t['id'];
        final secret = t['secret'];
        if (id is String && secret is String) {
          remote = parseAccess(
            url: url,
            clientId: id,
            clientSecret: secret,
          ).endpoint;
        }
      }
    }
    return ConnectionSettings(home: home, remote: remote);
  }

  @override
  Future<void> saveHome(LocalEndpoint? e) => e == null
      ? _prefs.remove(_homeKey)
      : _prefs.setString(_homeKey, jsonEncode(e));

  @override
  Future<void> saveRemote(AccessEndpoint? e) async {
    if (e == null) {
      // Token first: if the keystore refuses, the URL stays so removing
      // can be retried, and the user is told the token is still here.
      try {
        await _secrets.delete(_tokenKey);
      } on Object {
        throw const SecretStoreException(
          'Could not delete the token from this device\'s keystore. Try '
          'again, and revoke the token in Cloudflare.',
        );
      }
      await _prefs.remove(_remoteKey);
      return;
    }
    try {
      await _secrets.write(
        _tokenKey,
        jsonEncode({'id': e.clientId, 'secret': e.clientSecret}),
      );
    } on Object {
      throw const SecretStoreException(
        'Could not store the token securely. On Linux this needs a keyring '
        '(GNOME Keyring or KWallet) running.',
      );
    }
    await _prefs.setString(_remoteKey, jsonEncode({'url': '${e.origin}'}));
  }

  @override
  Future<Login?> loadLogin() async {
    String? s;
    try {
      s = await _secrets.read(_loginKey);
    } on Object {
      return null;
    }
    final j = _decode(s ?? '');
    if (j is! Map) return null;
    final u = j['user'];
    final p = j['password'];
    final c = j['session'];
    final at = j['at'];
    if (u is! String || p is! String) return null;
    return Login(
      u,
      p,
      session: c is String ? sessionCookie(c) : null,
      at: at is List ? {...at.whereType<String>()} : const {},
    );
  }

  @override
  Future<void> saveLogin(Login? l) async {
    try {
      if (l == null) {
        await _secrets.delete(_loginKey);
      } else {
        await _secrets.write(
          _loginKey,
          jsonEncode({
            'user': l.user,
            'password': l.password,
            'session': ?l.session,
            if (l.at.isNotEmpty) 'at': [...l.at],
          }),
        );
      }
    } on Object {
      throw SecretStoreException(
        l == null
            ? 'Could not delete the login from this device\'s keystore.'
            : 'Could not store the login securely. On Linux this needs a '
                  'keyring (GNOME Keyring or KWallet) running.',
      );
    }
  }

  static Object? _decode(String s) {
    try {
      return jsonDecode(s);
    } on FormatException {
      return null;
    }
  }
}

class MemorySettingsStore implements SettingsStore {
  MemorySettingsStore([this.settings = const ConnectionSettings()]);

  ConnectionSettings settings;
  bool secretsBroken = false;
  Login? login;

  @override
  Future<Login?> loadLogin() async => login;

  @override
  Future<void> saveLogin(Login? l) async {
    if (secretsBroken) {
      throw const SecretStoreException('Could not store the login securely.');
    }
    login = l;
  }

  @override
  Future<ConnectionSettings> load() async => settings;

  @override
  Future<void> saveHome(LocalEndpoint? e) async =>
      settings = settings.withHome(e);

  @override
  Future<void> saveRemote(AccessEndpoint? e) async {
    if (secretsBroken) {
      throw SecretStoreException(
        e == null
            ? 'Could not delete the token.'
            : 'Could not store the token securely.',
      );
    }
    settings = settings.withRemote(e);
  }
}
