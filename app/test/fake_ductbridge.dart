import 'dart:convert';
import 'dart:io';

import 'package:ductbridge_app/src/api/client.dart';
import 'package:ductbridge_app/src/api/endpoint.dart';
import 'package:http/http.dart' as http;

/// getSystemData from `ductbridge --simulate` (unit abcde, 4 zones).
Map<String, Object?> fixture() =>
    jsonDecode(File('test/fixtures/system_data.json').readAsStringSync())
        as Map<String, Object?>;

/// A ductbridge in memory: serves [system] and, unless [applyWrites] is
/// off, applies `setAircon` bodies to it straight away (the real one waits
/// for the control box).
class FakeDuctbridge extends http.BaseClient {
  FakeDuctbridge({Map<String, Object?>? system}) : system = system ?? fixture();

  Map<String, Object?> system;
  final requests = <http.BaseRequest>[];
  final setAirconBodies = <Object?>[];
  final scenesRun = <Object?>[];
  final monitorBodies = <Map<String, Object?>>[];
  final sceneBodies = <Map<String, Object?>>[];
  bool applyWrites = true;
  int status = 200;
  String? refuse;
  bool offline = false;

  /// When set, every request waits for it before answering.
  Future<void>? gate;

  @override
  Future<http.StreamedResponse> send(http.BaseRequest request) async {
    requests.add(request);
    if (gate != null) await gate;
    if (offline) throw const SocketException('offline');
    final path = request.url.path;
    final raw = request.url.query;
    Object? body;
    if (raw.startsWith('json=')) {
      body = jsonDecode(Uri.decodeComponent(raw.substring(5)));
    }
    Object? reply;
    var code = 200;
    switch (path) {
      case '/getSystemData':
        code = status;
        reply = status == 200 ? system : {'error': 'unit offline'};
      case '/setAircon':
        setAirconBodies.add(body);
        if (refuse != null) {
          reply = {'ack': false, 'reason': refuse, 'request': 'setAircon'};
        } else {
          if (applyWrites) {
            final ac1 = (body as Map<String, Object?>)['ac1'];
            final cur =
                ((system['aircons'] as Map)['ac1']) as Map<String, Object?>;
            _merge(cur, ac1 as Map<String, Object?>);
          }
          reply = {'ack': true, 'request': 'setAircon'};
        }
      case '/setMonitor':
        monitorBodies.add(body as Map<String, Object?>);
        if (refuse == null) {
          _save(body, 'myMonitors', 'monitors', 'monitorsOrder');
        }
        reply = {'ack': refuse == null, 'reason': ?refuse};
      case '/setScene':
        sceneBodies.add(body as Map<String, Object?>);
        if (refuse == null) _save(body, 'myScenes', 'scenes', 'scenesOrder');
        reply = {'ack': refuse == null, 'reason': ?refuse};
      case '/runScene':
        scenesRun.add(body);
        reply = {'ack': true, 'request': 'runScene'};
      default:
        code = 404;
        reply = {'error': 'not found'};
    }
    final bytes = utf8.encode(jsonEncode(reply));
    return http.StreamedResponse(Stream.value(bytes), code, request: request);
  }

  /// Adds, updates (top-level merge) or deletes (`name: ""`) by id, as
  /// ductbridge does.
  void _save(Map<String, Object?> b, String block, String items, String order) {
    final blk = (system[block] ??= <String, Object?>{}) as Map<String, Object?>;
    final all = (blk[items] ??= <String, Object?>{}) as Map<String, Object?>;
    final ids = (blk[order] ??= <Object?>[]) as List;
    final id = b['id'] as String;
    if (b['name'] == '') {
      all.remove(id);
      ids.remove(id);
      return;
    }
    final cur = all[id];
    all[id] = <String, Object?>{
      if (cur is Map) ...cur.cast<String, Object?>(),
      ...b,
    };
    if (!ids.contains(id) && !RegExp(r'^s[0-4]$').hasMatch(id)) ids.add(id);
  }

  static void _merge(Map<String, Object?> into, Map<String, Object?> patch) {
    patch.forEach((k, v) {
      final cur = into[k];
      if (cur is Map<String, Object?> && v is Map<String, Object?>) {
        _merge(cur, v);
      } else {
        into[k] = v;
      }
    });
  }
}

const testEndpoint = LocalEndpoint(host: '192.168.1.20');

DuctbridgeClient clientFor(FakeDuctbridge fake) =>
    DuctbridgeClient(testEndpoint, httpClient: fake);
