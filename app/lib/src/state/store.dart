import 'dart:convert';

import 'package:shared_preferences/shared_preferences.dart';

import '../api/endpoint.dart';

/// Remembers which ductbridge to talk to.
///
/// v1 stores only the address, which is not secret. v2's Cloudflare Access
/// service token must go in the platform keystore (Keychain, Android
/// Keystore, libsecret), not here.
abstract class EndpointStore {
  Future<Endpoint?> load();
  Future<void> save(Endpoint e);
  Future<void> clear();
}

class PrefsEndpointStore implements EndpointStore {
  PrefsEndpointStore([SharedPreferencesAsync? prefs])
    : _prefs = prefs ?? SharedPreferencesAsync();

  static const _key = 'endpoint.v1';
  final SharedPreferencesAsync _prefs;

  @override
  Future<Endpoint?> load() async {
    final s = await _prefs.getString(_key);
    if (s == null) return null;
    try {
      return Endpoint.fromJson(jsonDecode(s));
    } on FormatException {
      return null;
    }
  }

  @override
  Future<void> save(Endpoint e) => _prefs.setString(_key, jsonEncode(e));

  @override
  Future<void> clear() => _prefs.remove(_key);
}

class MemoryEndpointStore implements EndpointStore {
  MemoryEndpointStore([this.endpoint]);

  Endpoint? endpoint;

  @override
  Future<Endpoint?> load() async => endpoint;

  @override
  Future<void> save(Endpoint e) async => endpoint = e;

  @override
  Future<void> clear() async => endpoint = null;
}
