import '../model/system.dart';
import 'client.dart';

/// Talks to ductbridge at home when it can, and through Cloudflare Access
/// when it cannot.
///
/// Polls try home first (a short timeout, so leaving home is noticed
/// quickly), then remote. Once on remote, home is tried again at most every
/// [recheckHome], so arriving home moves back to the direct connection
/// without slowing every poll. A real answer from home (even "not ready")
/// keeps the app on home; only "unreachable" or "not allowed" (e.g. the
/// home name no longer resolves to a private address) moves it to remote.
///
/// Changes go the way the last poll went. A `setAircon` that cannot reach
/// home is sent again through remote: it carries absolute values, so
/// sending it twice is harmless; so are scene and event saves (merged by
/// id). Running a scene is not resent.
class FailoverClient implements AirconApi {
  FailoverClient({
    required this.home,
    required this.remote,
    this.recheckHome = const Duration(seconds: 60),
    DateTime Function()? clock,
  }) : _now = clock ?? DateTime.now;

  final AirconApi home;
  final AirconApi remote;
  final Duration recheckHome;
  final DateTime Function() _now;

  Via? _via;
  DateTime? _homeTried;

  @override
  Via? get via => _via;

  static bool _noRoute(ApiException e) =>
      e is UnreachableException || e is NotAllowedException;

  bool get _tryHomeFirst {
    if (_via != Via.remote) return true;
    final t = _homeTried;
    return t == null || !_now().isBefore(t.add(recheckHome));
  }

  @override
  Future<SystemData> fetchSystem() async {
    if (_tryHomeFirst) {
      _homeTried = _now();
      try {
        final d = await home.fetchSystem();
        _via = Via.home;
        return d;
      } on ApiException catch (e) {
        if (!_noRoute(e)) {
          _via = Via.home;
          rethrow;
        }
      }
    }
    try {
      final d = await remote.fetchSystem();
      _via = Via.remote;
      return d;
    } on ApiException catch (e) {
      if (!_noRoute(e)) _via = Via.remote;
      rethrow;
    }
  }

  @override
  Future<void> setAircon(Map<String, Object?> aircon) =>
      _resendable((c) => c.setAircon(aircon));

  @override
  Future<void> setMonitor(Map<String, Object?> monitor) =>
      _resendable((c) => c.setMonitor(monitor));

  @override
  Future<void> setScene(Map<String, Object?> scene) =>
      _resendable((c) => c.setScene(scene));

  @override
  Future<void> setSystemName(String name) =>
      _resendable((c) => c.setSystemName(name));

  // ductbridge's own paths: reads, absolute settings and logouts are safe
  // to repeat.
  @override
  Future<Object?> ductbridgeGet(
    String path, {
    Map<String, String> query = const {},
    Object? jsonParam,
    String? cookie,
  }) => _resendable(
    (c) => c.ductbridgeGet(
      path,
      query: query,
      jsonParam: jsonParam,
      cookie: cookie,
    ),
  );

  @override
  Future<String> ductbridgeLogin(String user, String password) =>
      _resendable((c) => c.ductbridgeLogin(user, password), onlyIfUnsent: true);

  @override
  Future<void> ductbridgeLogout(String cookie) =>
      _resendable((c) => c.ductbridgeLogout(cookie));

  /// Sends the way the last poll went; from home, resent remotely when home
  /// cannot be reached (only for requests that are safe to repeat). With
  /// [onlyIfUnsent] (logins: a failure counts towards ductbridge's lockout,
  /// a success opens a session), not when home may have got it but
  /// answered too late.
  Future<T> _resendable<T>(
    Future<T> Function(AirconApi) send, {
    bool onlyIfUnsent = false,
  }) async {
    if (_via == Via.remote) return send(remote);
    try {
      return await send(home);
    } on ApiException catch (e) {
      if (!_noRoute(e)) rethrow;
      if (onlyIfUnsent && e is UnreachableException && e.maybeSent) rethrow;
      _via = Via.remote;
      _homeTried = _now();
      return send(remote);
    }
  }

  @override
  Future<void> runScene(String id) =>
      _via == Via.remote ? remote.runScene(id) : home.runScene(id);

  @override
  void close() {
    home.close();
    remote.close();
  }
}
