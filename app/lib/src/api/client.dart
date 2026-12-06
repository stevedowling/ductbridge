import 'dart:async';
import 'dart:convert';
import 'dart:io' show HandshakeException;
import 'dart:typed_data';

import 'package:http/http.dart' as http;

import '../model/system.dart';
import 'endpoint.dart';

/// Why a request to ductbridge failed.
sealed class ApiException implements Exception {
  const ApiException(this.message);
  final String message;

  @override
  String toString() => message;
}

/// No answer: wrong address, ductbridge stopped, or not on the network.
class UnreachableException extends ApiException {
  const UnreachableException(super.message);
}

/// The address is not on a private network (or no longer resolves to
/// one), so nothing was sent.
class NotAllowedException extends ApiException {
  const NotAllowedException(super.message);
}

/// ductbridge answered 503: still discovering the system, or the aircon
/// unit is offline. [message] is ductbridge's own reason.
class NotReadyException extends ApiException {
  const NotReadyException(super.message);
}

/// ductbridge refused a change (`ack: false`); [message] is its reason.
class RefusedException extends ApiException {
  const RefusedException(super.message);
}

/// Cloudflare Access did not let the request through: the service token
/// is wrong, expired, or not allowed by a Service Auth policy.
class AccessDeniedException extends ApiException {
  const AccessDeniedException(super.message);
}

/// Anything else: an unexpected status or a reply that is not ductbridge's.
class ProtocolException extends ApiException {
  const ProtocolException(super.message);
}

/// The largest reply accepted. A full getSystemData with every scene is a
/// few hundred KiB at most.
const int maxReplyBytes = 2 * 1024 * 1024;

/// How the app is talking to ductbridge.
enum Via {
  /// Directly, on the home network or a VPN.
  home,

  /// Through Cloudflare Access.
  remote,
}

/// What the app needs from ductbridge, however it is reached.
abstract interface class AirconApi {
  Future<SystemData> fetchSystem();
  Future<void> setAircon(Map<String, Object?> aircon);
  Future<void> runScene(String id);

  /// Adds or updates an event (merged by id); `name: ""` deletes it.
  Future<void> setMonitor(Map<String, Object?> monitor);

  /// Adds or updates a scene (merged by id); `name: ""` deletes it.
  Future<void> setScene(Map<String, Object?> scene);

  /// The route the last successful request took; null before one.
  Via? get via;
  void close();
}

/// Talks to ductbridge's tablet API (port 2025).
///
/// Only the requests the official apps make are used (plus `setMonitor`,
/// which needs ductbridge 0.11 or later).
///
/// For a [LocalEndpoint], every request first resolves the host and checks
/// it is on a private network ([resolvePrivate]), then connects to that
/// checked address, so a saved name that later points at the internet gets
/// nothing. An [AccessEndpoint] is reached by name over HTTPS (certificate
/// checked as usual) with its service-token headers. Either way redirects
/// are never followed (so the token can never be sent anywhere else),
/// replies are size-limited, and a request that misses [timeout] is
/// aborted, not just abandoned.
class DuctbridgeClient implements AirconApi {
  DuctbridgeClient(
    this.endpoint, {
    http.Client? httpClient,
    this.timeout = const Duration(seconds: 8),
    this.resolve = systemResolver,
  }) : _http = httpClient ?? http.Client();

  final Endpoint endpoint;
  final Duration timeout;
  final Resolver resolve;
  final http.Client _http;

  @override
  Via? get via => switch (endpoint) {
    LocalEndpoint() => Via.home,
    AccessEndpoint() => Via.remote,
  };

  @override
  void close() => _http.close();

  /// `GET /getSystemData`.
  @override
  Future<SystemData> fetchSystem() async {
    final json = await _get('/getSystemData');
    final data = SystemData.tryParse(json);
    if (data == null) {
      throw const ProtocolException(
        'That address answered, but not like ductbridge',
      );
    }
    return data;
  }

  /// `GET /setAircon?json={"ac1": aircon}`: [aircon] holds `info` and/or
  /// `zones` with only the fields to change.
  @override
  Future<void> setAircon(Map<String, Object?> aircon) =>
      _ack('/setAircon', {'ac1': aircon});

  /// `GET /runScene?json="id"`.
  @override
  Future<void> runScene(String id) => _ack('/runScene', id);

  /// `GET /setScene?json={scene}`.
  @override
  Future<void> setScene(Map<String, Object?> scene) => _ack('/setScene', scene);

  /// `GET /setMonitor?json={event}`.
  @override
  Future<void> setMonitor(Map<String, Object?> monitor) =>
      _ack('/setMonitor', monitor);

  Future<void> _ack(String path, Object? body) async {
    final reply = await _get(path, jsonParam: body);
    if (reply is! Map || reply['ack'] is! bool) {
      throw const ProtocolException('Unexpected reply from ductbridge');
    }
    if (reply['ack'] != true) {
      final reason = reply['reason'];
      throw RefusedException(
        reason is String && reason.isNotEmpty ? reason : 'Refused',
      );
    }
  }

  /// Builds the request URI on [host] (default: the endpoint's). The `json`
  /// value is percent-encoded with [Uri.encodeComponent] (spaces as %20,
  /// "+" as %2B), which ductbridge and the original tablet both read.
  Uri uriFor(String path, {Object? jsonParam, String? host}) {
    var base = endpoint.baseUri.replace(path: path);
    if (host != null) base = base.replace(host: host);
    if (jsonParam == null) return base;
    final q = 'json=${Uri.encodeComponent(jsonEncode(jsonParam))}';
    return Uri.parse('$base?$q');
  }

  Future<Object?> _get(String path, {Object? jsonParam}) async {
    final e = endpoint;
    // One deadline for the whole request, name lookup included, so a
    // failover client's short home timeout really is short.
    final clock = Stopwatch()..start();
    String? connectTo;
    if (e is LocalEndpoint) {
      final target = await resolvePrivate(
        e,
        resolve: resolve,
        timeout: timeout,
      );
      final address = target.address;
      if (address == null) throw NotAllowedException(target.error!);
      connectTo = address.address;
    }
    final left = timeout - clock.elapsed;
    if (left <= Duration.zero) {
      throw UnreachableException('No answer from ${endpoint.label}');
    }

    final abort = Completer<void>();
    void stop() {
      if (!abort.isCompleted) abort.complete();
    }

    final request =
        http.AbortableRequest(
            'GET',
            uriFor(path, jsonParam: jsonParam, host: connectTo),
            abortTrigger: abort.future,
          )
          ..followRedirects = false
          ..headers.addAll(endpoint.headers)
          ..headers['Accept'] = 'application/json';
    // Connecting to the checked address; keep the name in Host.
    if (connectTo != null) request.headers['Host'] = e.baseUri.authority;
    final deadline = Timer(left, stop);
    final http.StreamedResponse response;
    final List<int> bytes;
    try {
      // The outer timeout is a backstop for clients that ignore the abort.
      final backstop = left + const Duration(seconds: 2);
      response = await _http.send(request).timeout(backstop);
      bytes = await _readLimited(response.stream, stop).timeout(backstop);
    } on ApiException {
      rethrow;
    } on http.RequestAbortedException {
      throw UnreachableException('No answer from ${endpoint.label}');
    } on TimeoutException {
      stop();
      throw UnreachableException('No answer from ${endpoint.label}');
    } on HandshakeException {
      throw UnreachableException(
        'Secure connection to ${endpoint.label} failed (certificate)',
      );
    } on Object {
      throw UnreachableException('Cannot reach ${endpoint.label}');
    } finally {
      deadline.cancel();
    }
    if (e is AccessEndpoint) _checkAccess(response);
    final Object? json;
    try {
      json = jsonDecode(utf8.decode(bytes));
    } on FormatException {
      throw ProtocolException(
        response.statusCode == 200
            ? 'That address answered, but not like ductbridge'
            : 'Unexpected reply (HTTP ${response.statusCode})',
      );
    }
    switch (response.statusCode) {
      case 200:
        return json;
      case 503:
        final e = json is Map ? json['error'] : null;
        throw NotReadyException(
          e is String && e.isNotEmpty ? e : 'ductbridge is not ready yet',
        );
      default:
        throw ProtocolException(
          'Unexpected reply (HTTP ${response.statusCode})',
        );
    }
  }

  /// Cloudflare Access answers a rejected service token with a redirect to
  /// its login page, or with 401/403 when strict service token
  /// authentication is on (Cloudflare's service-token docs).
  static void _checkAccess(http.StreamedResponse r) {
    final code = r.statusCode;
    if ((code >= 300 && code < 400) || code == 401 || code == 403) {
      throw const AccessDeniedException(
        'Cloudflare Access refused the service token. Check the Client ID '
        'and Secret, that the token has not expired, and that the Access '
        'application has a Service Auth policy for it.',
      );
    }
  }

  static Future<List<int>> _readLimited(
    Stream<List<int>> stream,
    void Function() abort,
  ) async {
    final out = BytesBuilder(copy: false);
    await for (final chunk in stream) {
      out.add(chunk);
      if (out.length > maxReplyBytes) {
        abort();
        throw const ProtocolException('Reply from ductbridge is too large');
      }
    }
    return out.takeBytes();
  }
}
