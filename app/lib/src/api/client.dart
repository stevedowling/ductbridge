import 'dart:async';
import 'dart:convert';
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

/// Anything else: an unexpected status or a reply that is not ductbridge's.
class ProtocolException extends ApiException {
  const ProtocolException(super.message);
}

/// The largest reply accepted. A full getSystemData with every scene is a
/// few hundred KiB at most.
const int maxReplyBytes = 2 * 1024 * 1024;

/// Talks to ductbridge's tablet API (port 2025).
///
/// Only the requests the official apps make are used, so the app works the
/// same against any ductbridge version.
///
/// Every request first resolves the host and checks it is on a private
/// network ([resolvePrivate]), then connects to that checked address, so a
/// saved name that later points at the internet gets nothing. Redirects are
/// never followed (so v2 credentials can never be sent anywhere but the
/// configured host), replies are size-limited, and a request that misses
/// [timeout] is aborted, not just abandoned.
class DuctbridgeClient {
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

  void close() => _http.close();

  /// `GET /getSystemData`.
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
  Future<void> setAircon(Map<String, Object?> aircon) =>
      _ack('/setAircon', {'ac1': aircon});

  /// `GET /runScene?json="id"`.
  Future<void> runScene(String id) => _ack('/runScene', id);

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
    final target = await resolvePrivate(endpoint, resolve: resolve);
    final address = target.address;
    if (address == null) throw NotAllowedException(target.error!);

    final abort = Completer<void>();
    void stop() {
      if (!abort.isCompleted) abort.complete();
    }

    final request =
        http.AbortableRequest(
            'GET',
            uriFor(path, jsonParam: jsonParam, host: address.address),
            abortTrigger: abort.future,
          )
          ..followRedirects = false
          ..headers.addAll(endpoint.headers)
          ..headers['Host'] = endpoint.baseUri.authority
          ..headers['Accept'] = 'application/json';
    final deadline = Timer(timeout, stop);
    final http.StreamedResponse response;
    final List<int> bytes;
    try {
      // The outer timeout is a backstop for clients that ignore the abort.
      final backstop = timeout + const Duration(seconds: 2);
      response = await _http.send(request).timeout(backstop);
      bytes = await _readLimited(response.stream, stop).timeout(backstop);
    } on ApiException {
      rethrow;
    } on http.RequestAbortedException {
      throw UnreachableException('No answer from ${endpoint.label}');
    } on TimeoutException {
      stop();
      throw UnreachableException('No answer from ${endpoint.label}');
    } on Object {
      throw UnreachableException('Cannot reach ${endpoint.label}');
    } finally {
      deadline.cancel();
    }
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
