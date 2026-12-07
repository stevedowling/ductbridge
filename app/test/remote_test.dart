import 'dart:convert';
import 'dart:io';

import 'package:ductbridge_app/src/api/client.dart';
import 'package:ductbridge_app/src/api/endpoint.dart';
import 'package:ductbridge_app/src/api/failover.dart';
import 'package:ductbridge_app/src/model/system.dart';
import 'package:ductbridge_app/src/state/store.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:shared_preferences_platform_interface/in_memory_shared_preferences_async.dart';
import 'package:shared_preferences_platform_interface/shared_preferences_async_platform_interface.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'fake_ductbridge.dart';

final remoteEndpoint = AccessEndpoint(
  origin: Uri.parse('https://aircon.example.com'),
  clientId: 'abc.access',
  clientSecret: 'cfast_secret',
);

class _Status extends http.BaseClient {
  _Status(this.code);
  final int code;
  @override
  Future<http.StreamedResponse> send(http.BaseRequest request) async =>
      http.StreamedResponse(Stream.value(utf8.encode('<html>')), code);
}

/// A scripted [AirconApi]: each call takes the next outcome.
class _Script implements AirconApi {
  _Script(this.data);
  final SystemData data;
  ApiException? fail;
  int fetches = 0;
  int logins = 0;
  final sets = <Map<String, Object?>>[];
  final scenes = <String>[];

  @override
  Future<SystemData> fetchSystem() async {
    fetches++;
    if (fail != null) throw fail!;
    return data;
  }

  @override
  Future<void> setAircon(Map<String, Object?> aircon) async {
    if (fail != null) throw fail!;
    sets.add(aircon);
  }

  @override
  Future<void> runScene(String id) async {
    if (fail != null) throw fail!;
    scenes.add(id);
  }

  @override
  Future<void> setMonitor(Map<String, Object?> monitor) async {
    if (fail != null) throw fail!;
    sets.add({'monitor': monitor});
  }

  @override
  Future<void> setScene(Map<String, Object?> scene) async {
    if (fail != null) throw fail!;
    sets.add({'scene': scene});
  }

  @override
  Future<void> setSystemName(String name) async {
    if (fail != null) throw fail!;
    sets.add({'system': name});
  }

  @override
  Future<Object?> ductbridgeGet(
    String path, {
    Map<String, String> query = const {},
    Object? jsonParam,
    String? cookie,
  }) async {
    if (fail != null) throw fail!;
    sets.add({'get': path});
    return {'path': path};
  }

  @override
  Future<String> ductbridgeLogin(String user, String password) async {
    if (fail != null) throw fail!;
    logins++;
    return 'ductbridge_session=x';
  }

  @override
  Future<void> ductbridgeLogout(String cookie) async {
    if (fail != null) throw fail!;
  }

  @override
  Via? get via => null;

  @override
  void close() {}
}

void main() {
  group('parseAccess', () {
    test('adds https, keeps a port, lower-cases the host', () {
      final e = parseAccess(
        url: ' Aircon.Example.com:8443 ',
        clientId: 'id',
        clientSecret: 'secret',
      ).endpoint!;
      expect(e.origin.toString(), 'https://aircon.example.com:8443');
      expect(e.label, 'aircon.example.com:8443');
    });

    test('refuses http, paths, queries, user info and private hosts', () {
      for (final u in [
        'http://aircon.example.com',
        'https://aircon.example.com/getSystemData',
        'https://aircon.example.com/?a=1',
        'https://user@aircon.example.com',
        'https://192.168.1.20',
      ]) {
        final r = parseAccess(url: u, clientId: 'id', clientSecret: 's');
        expect(r.endpoint, isNull, reason: u);
        expect(r.errors.keys, ['url'], reason: u);
      }
    });

    test('token fields: required, visible ASCII, pasted header stripped', () {
      final r = parseAccess(
        url: 'aircon.example.com',
        clientId: 'CF-Access-Client-Id: abc.access',
        clientSecret: 'cf-access-client-secret:cfast_x',
      );
      expect(r.endpoint!.clientId, 'abc.access');
      expect(r.endpoint!.clientSecret, 'cfast_x');
      final bad = parseAccess(
        url: 'aircon.example.com',
        clientId: '',
        clientSecret: 'a\nb',
      );
      expect(bad.errors.keys, unorderedEquals(['id', 'secret']));
    });
  });

  group('DuctbridgeClient over Access', () {
    test('sends the service token over https, by name', () async {
      final fake = FakeDuctbridge();
      await DuctbridgeClient(remoteEndpoint, httpClient: fake).fetchSystem();
      final r = fake.requests.single;
      expect(r.url.toString(), 'https://aircon.example.com/getSystemData');
      expect(r.headers['CF-Access-Client-Id'], 'abc.access');
      expect(r.headers['CF-Access-Client-Secret'], 'cfast_secret');
      expect(r.followRedirects, isFalse);
    });

    test('a local endpoint never sends Access headers', () async {
      final fake = FakeDuctbridge();
      await clientFor(fake).fetchSystem();
      expect(
        fake.requests.single.headers.keys.where((k) => k.startsWith('CF-')),
        isEmpty,
      );
    });

    test('name lookup counts against the timeout', () async {
      final fake = FakeDuctbridge();
      final c = DuctbridgeClient(
        const LocalEndpoint(host: 'ductbridge.local'),
        httpClient: fake,
        timeout: const Duration(milliseconds: 50),
        resolve: (_) async {
          await Future<void>.delayed(const Duration(milliseconds: 200));
          return [InternetAddress('192.168.1.20')];
        },
      );
      final t = Stopwatch()..start();
      await expectLater(c.fetchSystem(), throwsA(isA<ApiException>()));
      expect(t.elapsed, lessThan(const Duration(milliseconds: 150)));
      expect(fake.requests, isEmpty);
    });

    for (final code in [302, 401, 403]) {
      test('HTTP $code from Access is AccessDenied', () {
        final c = DuctbridgeClient(remoteEndpoint, httpClient: _Status(code));
        expect(c.fetchSystem(), throwsA(isA<AccessDeniedException>()));
      });
    }
  });

  group('FailoverClient', () {
    late SystemData data;
    late _Script home;
    late _Script remote;
    late DateTime now;
    late FailoverClient c;

    setUp(() {
      data = SystemData.tryParse(fixture())!;
      home = _Script(data);
      remote = _Script(data);
      now = DateTime(2026);
      c = FailoverClient(home: home, remote: remote, clock: () => now);
    });

    test('uses home when it answers', () async {
      await c.fetchSystem();
      expect(c.via, Via.home);
      expect(remote.fetches, 0);
    });

    test('falls back to remote and rechecks home after 60 s', () async {
      home.fail = const UnreachableException('x');
      await c.fetchSystem();
      expect(c.via, Via.remote);
      await c.fetchSystem();
      expect(home.fetches, 1, reason: 'not retried within 60 s');
      home.fail = null;
      now = now.add(const Duration(seconds: 60));
      await c.fetchSystem();
      expect(c.via, Via.home);
      expect(home.fetches, 2);
    });

    test('not ready at home does not fail over', () async {
      home.fail = const NotReadyException('starting');
      await expectLater(c.fetchSystem(), throwsA(isA<NotReadyException>()));
      expect(remote.fetches, 0);
      expect(c.via, Via.home);
    });

    test('setAircon that cannot reach home is resent remotely', () async {
      await c.fetchSystem();
      home.fail = const UnreachableException('x');
      await c.setAircon({
        'info': {'state': 'on'},
      });
      expect(remote.sets, hasLength(1));
      expect(c.via, Via.remote);
    });

    test('a refusal from home is not resent', () async {
      home.fail = const RefusedException('no');
      await expectLater(
        c.setAircon({
          'info': {'state': 'on'},
        }),
        throwsA(isA<RefusedException>()),
      );
      expect(remote.sets, isEmpty);
    });

    test('a login home may have got is not resent remotely', () async {
      home.fail = const UnreachableException('late', maybeSent: true);
      await expectLater(
        c.ductbridgeLogin('me', 'pw'),
        throwsA(isA<UnreachableException>()),
      );
      expect(remote.logins, 0);
      // Home not reachable at all: sent remotely.
      home.fail = const UnreachableException('refused');
      expect(await c.ductbridgeLogin('me', 'pw'), 'ductbridge_session=x');
      expect(remote.logins, 1);
    });

    test('scenes go the way the last poll went', () async {
      home.fail = const UnreachableException('x');
      await c.fetchSystem();
      await c.runScene('s1');
      expect(remote.scenes, ['s1']);
    });
  });

  group('PrefsSettingsStore', () {
    setUp(() {
      SharedPreferencesAsyncPlatform.instance =
          InMemorySharedPreferencesAsync.empty();
    });

    test('round trip; the token is only in the secret store', () async {
      final secrets = MemorySecretStore();
      final prefs = SharedPreferencesAsync();
      final s = PrefsSettingsStore(prefs: prefs, secrets: secrets);
      await s.saveHome(testEndpoint);
      await s.saveRemote(remoteEndpoint);
      expect(
        await s.load(),
        ConnectionSettings(home: testEndpoint, remote: remoteEndpoint),
      );
      final all = await prefs.getAll();
      expect(all.values.join(), isNot(contains('cfast_secret')));
      expect(secrets.values.values.single, contains('cfast_secret'));

      await s.saveRemote(null);
      expect(secrets.values, isEmpty);
      expect(await s.load(), const ConnectionSettings(home: testEndpoint));
    });

    test('no keyring: refused with a message, nothing saved', () async {
      final s = PrefsSettingsStore(secrets: MemorySecretStore()..broken = true);
      await expectLater(
        s.saveRemote(remoteEndpoint),
        throwsA(isA<SecretStoreException>()),
      );
      expect((await s.load()).remote, isNull);
    });

    test('unexpected stored JSON is ignored, not a crash', () async {
      final prefs = SharedPreferencesAsync();
      await prefs.setString('endpoint.v1', '"x"');
      await prefs.setString('remote.v1', '[]');
      final s = PrefsSettingsStore(prefs: prefs, secrets: MemorySecretStore());
      expect(await s.load(), const ConnectionSettings());
    });

    test('a refused delete keeps the URL so removal can be retried', () async {
      final secrets = MemorySecretStore();
      final s = PrefsSettingsStore(secrets: secrets);
      await s.saveRemote(remoteEndpoint);
      secrets.broken = true;
      await expectLater(
        s.saveRemote(null),
        throwsA(isA<SecretStoreException>()),
      );
      secrets.broken = false;
      expect((await s.load()).remote, remoteEndpoint);
      await s.saveRemote(null);
      expect((await s.load()).remote, isNull);
    });

    test('a lost token drops remote access, keeps home', () async {
      final secrets = MemorySecretStore();
      final s = PrefsSettingsStore(secrets: secrets);
      await s.saveHome(testEndpoint);
      await s.saveRemote(remoteEndpoint);
      secrets.values.clear();
      expect(await s.load(), const ConnectionSettings(home: testEndpoint));
    });
  });
}
