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

  /// ductbridge's own login (`web_auth`): "ok" (on, set up), "setup" (on,
  /// none set up yet) or "off".
  String auth = 'ok';
  String user = 'me';
  String password = 'correct horse';
  final sessions = <String>{};
  int logins = 0;

  /// Too many failed logins: every login is answered 429.
  bool lockedOut = false;
  final systemNames = <String>[];
  final damperRequests = <Map<String, String>>[];

  /// `/ductbridge/capabilities` (open, no login); null answers 404, as
  /// ductbridge before 0.13 does.
  Map<String, Object?>? capabilities = {
    'autoFan': true,
    'autoFanRefused': false,
  };

  /// `/ductbridge/settings` as ductbridge reports them.
  Map<String, Object?> settings = {
    'mySleepSaver': <String, Object?>{
      'start': '22:00',
      'end': '06:00',
      'nightMode': 'vent',
      'coolEnough': 0.5,
      'tooWarm': 1.5,
      'minSwitchMinutes': 20,
      'rooms': <String, Object?>{},
    },
    'myFan': <String, Object?>{
      'band': 1.0,
      'minOpen': 30.0,
      'lowMax': 50.0,
      'mediumMax': 75.0,
      'hysteresis': 5.0,
      'worstHigh': 1.5,
      'worstMedium': 0.5,
      'weights': <String, Object?>{},
      'weightLowMax': 0.0,
      'weightMediumMax': 0.0,
      'weightByDamper': false,
    },
    'diagnostics': <String, Object?>{'missingHours': 6.0},
  };
  final settingsBodies = <Map<String, Object?>>[];

  Map<String, Object?> diagnostics = {
    'missingAfterHours': 6.0,
    'zones': {
      '1': {
        'sensor': true,
        'measuredTemp': 25.4,
        'rssi': 50,
        'sensorClash': false,
        'lowBattery': false,
        'tempChangedSecondsAgo': 120,
        'rssiChangedSecondsAgo': null,
        'watchedSeconds': 3600,
        'mayBeMissing': false,
      },
      '2': {
        'sensor': true,
        'measuredTemp': 27.1,
        'rssi': 40,
        'sensorClash': false,
        'lowBattery': true,
        'tempChangedSecondsAgo': null,
        'rssiChangedSecondsAgo': null,
        'watchedSeconds': 30000,
        'mayBeMissing': true,
      },
    },
    'events': [
      {
        'secondsAgo': 600,
        'zone': 2,
        'event': 'lowBattery',
        'on': true,
        'zones': {
          '1': {'measuredTemp': 25.4, 'rssi': 50},
          '2': {'measuredTemp': 27.1, 'rssi': 0},
        },
      },
    ],
  };

  /// When set, every request waits for it before answering.
  Future<void>? gate;

  @override
  Future<http.StreamedResponse> send(http.BaseRequest request) async {
    requests.add(request);
    if (gate != null) await gate;
    if (offline) throw const SocketException('Connection refused');
    final path = request.url.path;
    final raw = request.url.query;
    Object? body;
    if (raw.startsWith('json=')) {
      body = jsonDecode(Uri.decodeComponent(raw.substring(5)));
    }
    Object? reply;
    var code = 200;
    if (path.startsWith('/ductbridge/')) {
      (code, reply) = _ductbridge(request, path, body);
      final bytes = utf8.encode(jsonEncode(reply));
      return http.StreamedResponse(
        Stream.value(bytes),
        code,
        request: request,
        headers: {
          if (code == 200 && path == '/ductbridge/login')
            'set-cookie':
                'ductbridge_session=${sessions.last}; Path=/ductbridge; '
                'HttpOnly; SameSite=Strict; Max-Age=2592000',
        },
      );
    }
    switch (path) {
      case '/getSystemData':
        code = status;
        reply = status == 200 ? system : {'error': 'unit offline'};
      case '/setAircon':
        setAirconBodies.add(body);
        if (refuse != null) {
          reply = {'ack': false, 'reason': refuse, 'request': 'setAircon'};
        } else {
          final sys = (body as Map<String, Object?>)['system'];
          if (sys is Map) {
            systemNames.add(sys['name'] as String);
            (system['system'] as Map)['name'] = sys['name'];
          }
          final ac1 = body['ac1'];
          if (applyWrites && ac1 is Map<String, Object?>) {
            final cur =
                ((system['aircons'] as Map)['ac1']) as Map<String, Object?>;
            _merge(cur, ac1);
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

  bool _authorised(http.BaseRequest r) {
    if (auth == 'off') return true;
    final c = r.headers['Cookie'] ?? '';
    return sessions.any((s) => c == 'ductbridge_session=$s');
  }

  (int, Object?) _ductbridge(http.BaseRequest r, String path, Object? body) {
    if (path == '/ductbridge/auth') {
      if (auth != 'ok') return (200, {'auth': auth});
      return (200, {'auth': _authorised(r) ? 'ok' : 'login'});
    }
    if (path == '/ductbridge/login') {
      logins++;
      if (auth == 'setup') {
        return (409, {'ack': false, 'reason': 'no login set up yet'});
      }
      if (lockedOut) {
        return (429, {'ack': false, 'reason': 'too many failed logins'});
      }
      final b = jsonDecode(utf8.decode((r as http.Request).bodyBytes)) as Map;
      if (r.headers['Content-Type'] != 'application/json') {
        return (415, {'ack': false, 'reason': 'send JSON'});
      }
      if (b['user'] != user || b['password'] != password) {
        return (401, {'ack': false, 'reason': 'wrong username or password'});
      }
      sessions.add('s$logins');
      return (200, {'ack': true});
    }
    if (path == '/ductbridge/capabilities') {
      final c = capabilities;
      return c == null ? (404, {'ack': false}) : (200, c);
    }
    if (path == '/ductbridge/logout') {
      final c = r.headers['Cookie'] ?? '';
      sessions.removeWhere((s) => c == 'ductbridge_session=$s');
      return (200, {'ack': true});
    }
    if (!_authorised(r)) {
      return (401, {'ack': false, 'reason': 'login required'});
    }
    final q = r.url.queryParameters;
    switch (path) {
      case '/ductbridge/settings':
        return (200, settings);
      case '/ductbridge/setSettings':
        final b = body as Map<String, Object?>;
        settingsBodies.add(b);
        if (refuse != null) {
          return (200, {'ack': false, 'reason': refuse, 'settings': settings});
        }
        b.forEach((k, v) {
          final cur = settings[k] as Map<String, Object?>;
          (v as Map<String, Object?>).forEach((f, x) => cur[f] = x);
        });
        return (200, {'ack': true, 'settings': settings});
      case '/ductbridge/setDampers':
        damperRequests.add(q);
        final key = 'z${q['zone']!.padLeft(2, '0')}';
        final zones = (system['aircons'] as Map)['ac1']['zones'] as Map;
        final z = zones[key] as Map<String, Object?>?;
        if (refuse != null || z == null) {
          return (200, {'ack': false, 'reason': refuse ?? 'zone must be 1-4'});
        }
        if (applyWrites) {
          z['minDamper'] = int.parse(q['min']!);
          z['maxDamper'] = int.parse(q['max']!);
        }
        return (
          200,
          {
            'ack': true,
            'zone': {'zone': int.parse(q['zone']!)},
          },
        );
      case '/ductbridge/diagnostics':
        return (200, diagnostics);
      case '/ductbridge/status':
        return (
          200,
          {
            'version': '0.12.0',
            'mode': 'Active',
            'phase': 'Steady',
            'transport': 'legacy-xml',
            'unit': '07:abcde',
            'pings': 42,
          },
        );
    }
    return (404, {'error': 'not found'});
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
