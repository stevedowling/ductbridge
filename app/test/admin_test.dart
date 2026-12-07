import 'dart:convert';
import 'dart:io';

import 'package:ductbridge_app/src/api/client.dart';
import 'package:ductbridge_app/src/api/endpoint.dart';
import 'package:ductbridge_app/src/api/failover.dart';
import 'package:ductbridge_app/src/state/admin.dart';
import 'package:ductbridge_app/src/state/store.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:shared_preferences_platform_interface/in_memory_shared_preferences_async.dart';
import 'package:shared_preferences_platform_interface/shared_preferences_async_platform_interface.dart';

import 'fake_ductbridge.dart';

/// Answers everything with [code] and [body] (e.g. Cloudflare's refusal).
class _Fixed extends http.BaseClient {
  _Fixed(this.code, this.body);
  final int code;
  final String body;
  @override
  Future<http.StreamedResponse> send(http.BaseRequest request) async =>
      http.StreamedResponse(Stream.value(utf8.encode(body)), code);
}

/// Fails every request with [error].
class _Throws extends http.BaseClient {
  _Throws(this.error);
  final Object error;
  @override
  Future<http.StreamedResponse> send(http.BaseRequest request) async =>
      throw error;
}

final _remote = AccessEndpoint(
  origin: Uri.parse('https://aircon.example.com'),
  clientId: 'abc.access',
  clientSecret: 'cfast_secret',
);

void main() {
  group('client', () {
    test('logs in by POSTing JSON and returns the session cookie', () async {
      final fake = FakeDuctbridge();
      final c = clientFor(fake);
      final cookie = await c.ductbridgeLogin('me', 'correct horse');
      expect(cookie, 'ductbridge_session=s1');
      final r = fake.requests.last as http.Request;
      expect(r.method, 'POST');
      expect(r.url.path, '/ductbridge/login');
      expect(jsonDecode(r.body), {'user': 'me', 'password': 'correct horse'});
      await expectLater(
        c.ductbridgeLogin('me', 'wrong'),
        throwsA(
          isA<LoginFailedException>().having(
            (e) => e.message,
            'message',
            'wrong username or password',
          ),
        ),
      );
    });

    test('sends the cookie; ductbridge 401 means "log in"', () async {
      final fake = FakeDuctbridge();
      final c = clientFor(fake);
      await expectLater(
        c.ductbridgeGet('/ductbridge/settings'),
        throwsA(isA<LoginRequiredException>()),
      );
      final cookie = await c.ductbridgeLogin('me', 'correct horse');
      final s = await c.ductbridgeGet('/ductbridge/settings', cookie: cookie);
      expect((s as Map)['myFan'], isA<Map>());
      expect(fake.requests.last.headers['Cookie'], 'ductbridge_session=s1');
      // Query parameters and json parameters.
      await c.ductbridgeGet(
        '/ductbridge/setDampers',
        query: {'zone': '2', 'min': '10', 'max': '90'},
        cookie: cookie,
      );
      expect(fake.requests.last.url.query, 'zone=2&min=10&max=90');
      await c.ductbridgeGet(
        '/ductbridge/setSettings',
        jsonParam: {
          'myFan': {'band': 2},
        },
        cookie: cookie,
      );
      expect(
        fake.requests.last.url.query,
        'json=${Uri.encodeComponent('{"myFan":{"band":2}}')}',
      );
    });

    test('through Cloudflare: its refusal is not a ductbridge login', () async {
      final viaHtml = DuctbridgeClient(
        _remote,
        httpClient: _Fixed(403, '<html>'),
      );
      await expectLater(
        viaHtml.ductbridgeGet('/ductbridge/settings'),
        throwsA(isA<AccessDeniedException>()),
      );
      // ductbridge's own JSON 401 passed through the tunnel.
      final viaJson = DuctbridgeClient(
        _remote,
        httpClient: _Fixed(401, '{"ack":false,"reason":"login required"}'),
      );
      await expectLater(
        viaJson.ductbridgeGet('/ductbridge/settings'),
        throwsA(isA<LoginRequiredException>()),
      );
    });

    test(
      'through Cloudflare: a refusal at login is an Access problem',
      () async {
        for (final (code, body) in [(401, '<html>'), (302, ''), (403, '')]) {
          final c = DuctbridgeClient(_remote, httpClient: _Fixed(code, body));
          await expectLater(
            c.ductbridgeLogin('me', 'pw'),
            throwsA(isA<AccessDeniedException>()),
            reason: '$code',
          );
        }
        // ductbridge's own refusal through the tunnel stays a login failure.
        final c = DuctbridgeClient(
          _remote,
          httpClient: _Fixed(
            401,
            '{"ack":false,"reason":"wrong username or password"}',
          ),
        );
        await expectLater(
          c.ductbridgeLogin('me', 'pw'),
          throwsA(isA<LoginFailedException>()),
        );
      },
    );

    test('only a connection never made counts as not sent', () async {
      for (final (error, maybeSent) in [
        (const SocketException('Connection refused'), false),
        (const SocketException('No route to host'), false),
        (const SocketException('Connection reset by peer'), true),
        (StateError('broken reply'), true),
      ]) {
        final c = DuctbridgeClient(testEndpoint, httpClient: _Throws(error));
        await expectLater(
          c.ductbridgeLogin('me', 'pw'),
          throwsA(
            isA<UnreachableException>().having(
              (e) => e.maybeSent,
              'maybeSent',
              maybeSent,
            ),
          ),
          reason: '$error',
        );
      }
    });

    test('sessionCookie reads Set-Cookie', () {
      expect(
        sessionCookie(
          'ductbridge_session=ab12; Path=/ductbridge; HttpOnly; Max-Age=9',
        ),
        'ductbridge_session=ab12',
      );
      expect(sessionCookie('other=1'), isNull);
      expect(sessionCookie(null), isNull);
    });

    test('renames the system with setAircon, not /setMySystem', () async {
      final fake = FakeDuctbridge();
      await clientFor(fake).setSystemName('Beach house');
      expect(fake.systemNames, ['Beach house']);
      expect(fake.requests.last.url.path, '/setAircon');
    });

    test('failover sends ductbridge requests home, then remote', () async {
      final home = FakeDuctbridge()..offline = true;
      final remote = FakeDuctbridge();
      final f = FailoverClient(
        home: clientFor(home),
        remote: DuctbridgeClient(_remote, httpClient: remote),
      );
      final cookie = await f.ductbridgeLogin('me', 'correct horse');
      expect(remote.logins, 1);
      expect(f.via, Via.remote);
      await f.ductbridgeGet('/ductbridge/status', cookie: cookie);
      expect(remote.requests.last.url.path, '/ductbridge/status');
    });
  });

  group('DuctbridgeAdmin', () {
    test('logs in again with the saved login and retries', () async {
      final fake = FakeDuctbridge();
      final store = MemorySettingsStore()
        ..login = const Login('me', 'correct horse');
      final a = DuctbridgeAdmin(clientFor(fake), store);
      final s = await a.settings();
      expect(s['diagnostics'], {'missingHours': 6.0});
      expect(a.auth, AdminAuth.ok);
      expect(fake.logins, 1);
      // ductbridge restarted: sessions gone. One re-login, then retried.
      fake.sessions.clear();
      await a.status();
      expect(fake.logins, 2);
    });

    test('without a saved login: "log in to change this"', () async {
      final fake = FakeDuctbridge();
      final a = DuctbridgeAdmin(clientFor(fake), MemorySettingsStore());
      await a.check();
      expect(a.auth, AdminAuth.loggedOut);
      await expectLater(
        a.setDampers(1, 0, 100),
        throwsA(
          isA<LoginRequiredException>().having(
            (e) => e.message,
            'message',
            needLoginText,
          ),
        ),
      );
      expect(fake.damperRequests, isEmpty);
      // Logging in saves the login (keystore) and unlocks.
      expect(await a.logIn('me', 'nope'), 'wrong username or password');
      expect(a.store is MemorySettingsStore, isTrue);
      expect((a.store as MemorySettingsStore).login, isNull);
      expect(await a.logIn('me', 'correct horse'), isNull);
      final saved = (a.store as MemorySettingsStore).login!;
      expect((saved.user, saved.password), ('me', 'correct horse'));
      expect(saved.session, 'ductbridge_session=s2');
      await a.setDampers(1, 10, 90);
      expect(fake.damperRequests.last, {'zone': '1', 'min': '10', 'max': '90'});
      // Forgetting the login also ends the session on ductbridge.
      expect(fake.sessions, contains('s2'));
      expect(await a.logOut(), isNull);
      expect((a.store as MemorySettingsStore).login, isNull);
      expect(fake.sessions, isEmpty);
    });

    test('a refused saved login is reported', () async {
      final fake = FakeDuctbridge();
      final store = MemorySettingsStore()..login = const Login('me', 'old');
      final a = DuctbridgeAdmin(clientFor(fake), store);
      await expectLater(a.settings(), throwsA(isA<LoginRequiredException>()));
      expect(a.auth, AdminAuth.loggedOut);
      expect(a.message, contains('refused the saved login'));
      expect(fake.logins, 1);
      // Every screen opening checks again: the refused login is not
      // retried (each failure counts towards ductbridge's lockout).
      for (var i = 0; i < 5; i++) {
        await a.check();
        await expectLater(
          a.diagnostics(),
          throwsA(isA<LoginRequiredException>()),
        );
      }
      expect(fake.logins, 1);
      expect(a.message, contains('refused the saved login'));
      // Forgotten, so a restart does not try it again either.
      expect(store.login, isNull);
      // Logging in again works and allows re-logins again.
      expect(await a.logIn('me', 'correct horse'), isNull);
      fake.sessions.clear();
      await a.status();
      expect(fake.logins, 3);
    });

    test('a lockout does not mark the saved login as refused', () async {
      final fake = FakeDuctbridge()..lockedOut = true;
      final store = MemorySettingsStore()
        ..login = const Login('me', 'correct horse');
      final a = DuctbridgeAdmin(clientFor(fake), store);
      await expectLater(
        a.settings(),
        throwsA(
          isA<LoginFailedException>().having(
            (e) => e.message,
            'message',
            contains('too many'),
          ),
        ),
      );
      expect(a.message, isNot(contains('refused the saved login')));
      // Lockout over: the saved login is used again.
      fake.lockedOut = false;
      await a.settings();
      expect(a.auth, AdminAuth.ok);
      expect(fake.logins, 2);
    });

    test('overlapping checks and requests send one login', () async {
      final fake = FakeDuctbridge();
      final store = MemorySettingsStore()..login = const Login('me', 'old');
      final a = DuctbridgeAdmin(clientFor(fake), store);
      await Future.wait([
        a.check(),
        a.check(),
        a.diagnostics().then((_) {}, onError: (Object _) {}),
        a.status().then((_) {}, onError: (Object _) {}),
      ]);
      expect(fake.logins, 1);
      expect(a.message, contains('refused the saved login'));
    });

    test('logging in again ends the previous session', () async {
      final fake = FakeDuctbridge();
      final a = DuctbridgeAdmin(clientFor(fake), MemorySettingsStore());
      expect(await a.logIn('me', 'correct horse'), isNull);
      expect(fake.sessions, {'s1'});
      expect(await a.logIn('me', 'correct horse'), isNull);
      await pumpEventQueue();
      expect(fake.sessions, {'s2'});
    });

    test('logging out right after start ends the saved session', () async {
      final fake = FakeDuctbridge()..sessions.add('s9');
      final store = MemorySettingsStore()
        ..login = const Login(
          'me',
          'correct horse',
          session: 'ductbridge_session=s9',
        );
      // No check or request first (Settings → Forget).
      expect(await DuctbridgeAdmin(clientFor(fake), store).logOut(), isNull);
      expect(fake.sessions, isEmpty);
      expect(store.login, isNull);
    });

    test('a late 401 reuses a session another request just opened', () async {
      final fake = FakeDuctbridge();
      final store = MemorySettingsStore()
        ..login = const Login(
          'me',
          'correct horse',
          session: 'ductbridge_session=gone',
        );
      final a = DuctbridgeAdmin(clientFor(fake), store);
      await a.status();
      expect(fake.logins, 1);
      // A request still holding the expired cookie... simulated by
      // ductbridge forgetting it after the other request logged in.
      fake.sessions.clear();
      await Future.wait([a.status(), a.diagnostics()]);
      expect(fake.logins, 2);
    });

    test('the saved login is known without a check', () async {
      final store = MemorySettingsStore()
        ..login = const Login('me', 'correct horse');
      final a = DuctbridgeAdmin(clientFor(FakeDuctbridge()), store);
      var told = false;
      a.addListener(() => told = true);
      await pumpEventQueue();
      expect((a.user, a.auth, told), ('me', AdminAuth.unknown, true));
    });

    test(
      'unreachable is not a login problem; checking again recovers',
      () async {
        final fake = FakeDuctbridge()..offline = true;
        final store = MemorySettingsStore()
          ..login = const Login('me', 'correct horse');
        final a = DuctbridgeAdmin(clientFor(fake), store);
        await a.check();
        expect(a.auth, AdminAuth.failed);
        expect(a.message, contains('reach'));
        expect(fake.logins, 0);
        fake.offline = false;
        await a.check();
        expect(a.auth, AdminAuth.ok);
      },
    );

    test('a login still on its way when logging out is ended', () async {
      final fake = FakeDuctbridge();
      final store = MemorySettingsStore();
      final a = DuctbridgeAdmin(clientFor(fake), store);
      final login = a.logIn('me', 'correct horse');
      await a.logOut();
      expect(await login, isNotNull);
      await pumpEventQueue();
      expect(fake.sessions, isEmpty);
      expect(store.login, isNull);
      expect(a.auth, AdminAuth.loggedOut);
    });

    test('a new address asks first; a new token does not', () {
      const home = LocalEndpoint(host: '192.168.1.20', port: 2025);
      const other = LocalEndpoint(host: '192.168.1.30', port: 2025);
      final s = ConnectionSettings(home: home, remote: _remote);
      // A login saved before addresses were kept: counts for the current.
      const old = Login('me', 'pw');
      expect(loginNeedsConfirm(old, s, addressOf(home)), isFalse);
      expect(loginNeedsConfirm(old, s, addressOf(other)), isTrue);
      expect(loginNeedsConfirm(null, s, addressOf(other)), isFalse);
      final rotated = AccessEndpoint(
        origin: _remote.origin,
        clientId: 'new.access',
        clientSecret: 'cfast_new',
      );
      expect(loginNeedsConfirm(old, s, addressOf(rotated)), isFalse);
      // Remote removed, then another origin added: still asked, since the
      // login only knows where it was used.
      final used = old.withAddresses(addressesOf(s));
      final elsewhere = AccessEndpoint(
        origin: Uri.parse('https://elsewhere.example.com'),
        clientId: 'abc.access',
        clientSecret: 'cfast_secret',
      );
      expect(
        loginNeedsConfirm(
          used,
          const ConnectionSettings(home: home),
          addressOf(elsewhere),
        ),
        isTrue,
      );
      // Kept for the new address: not asked again.
      expect(
        loginNeedsConfirm(
          used.withAddresses({addressOf(other)}),
          s,
          addressOf(other),
        ),
        isFalse,
      );
    });

    test('a login made here records the connection\'s addresses', () async {
      final fake = FakeDuctbridge();
      final store = MemorySettingsStore();
      final a = DuctbridgeAdmin(
        clientFor(fake),
        store,
        addresses: {addressOf(testEndpoint)},
      );
      await a.logIn('me', 'correct horse');
      expect(store.login!.at, {addressOf(testEndpoint)});
    });

    test('a refused saved login no longer shows as saved', () async {
      final fake = FakeDuctbridge();
      final store = MemorySettingsStore()..login = const Login('me', 'old');
      final a = DuctbridgeAdmin(clientFor(fake), store);
      await a.check();
      expect(a.user, isNull);
      expect(a.lastUser, 'me');
    });

    test('logging out while ductbridge is unreachable', () async {
      final fake = FakeDuctbridge();
      final store = MemorySettingsStore();
      final a = DuctbridgeAdmin(clientFor(fake), store);
      await a.logIn('me', 'correct horse');
      fake.offline = true;
      expect(await a.logOut(), isNull);
      expect(store.login, isNull);
      expect(a.auth, AdminAuth.loggedOut);
    });

    test('the session is reused across app starts', () async {
      final fake = FakeDuctbridge();
      final store = MemorySettingsStore()
        ..login = const Login('me', 'correct horse');
      await DuctbridgeAdmin(clientFor(fake), store).settings();
      expect(fake.logins, 1);
      expect(store.login!.session, 'ductbridge_session=s1');
      // A new start (new admin): no new login, no new session.
      final again = DuctbridgeAdmin(clientFor(fake), store);
      await again.check();
      expect(again.auth, AdminAuth.ok);
      await again.settings();
      expect(fake.logins, 1);
      expect(fake.sessions, {'s1'});
    });

    test('a result after dispose does not throw', () async {
      final fake = FakeDuctbridge();
      final a = DuctbridgeAdmin(clientFor(fake), MemorySettingsStore());
      final pending = a.check();
      a.dispose();
      await pending;
    });

    test('login switched off: no cookie needed', () async {
      final fake = FakeDuctbridge()..auth = 'off';
      final a = DuctbridgeAdmin(clientFor(fake), MemorySettingsStore());
      await a.check();
      expect(a.auth, AdminAuth.off);
      expect(a.ready, isTrue);
      await a.diagnostics();
      expect(fake.logins, 0);
    });

    test('no login set up yet: points to the web app', () async {
      final fake = FakeDuctbridge()..auth = 'setup';
      final a = DuctbridgeAdmin(clientFor(fake), MemorySettingsStore());
      await a.check();
      expect(a.auth, AdminAuth.setup);
      expect(a.message, contains('web app'));
    });

    test('setSettings shows ductbridge\'s reason on refusal', () async {
      final fake = FakeDuctbridge()
        ..auth = 'off'
        ..refuse = 'myFan out of range: band 0.1–10 °C';
      final a = DuctbridgeAdmin(clientFor(fake), MemorySettingsStore());
      await a.check();
      await expectLater(
        a.setSettings({
          'myFan': {'band': 20},
        }),
        throwsA(
          isA<RefusedException>().having(
            (e) => e.message,
            'message',
            contains('band'),
          ),
        ),
      );
    });

    test('the login is kept in the keystore only', () async {
      SharedPreferencesAsyncPlatform.instance =
          InMemorySharedPreferencesAsync.empty();
      final secrets = MemorySecretStore();
      final store = PrefsSettingsStore(secrets: secrets);
      await store.saveLogin(const Login('me', 'pw'));
      expect(jsonDecode(secrets.values['ductbridge.login.v1']!), {
        'user': 'me',
        'password': 'pw',
      });
      expect(await store.loadLogin(), const Login('me', 'pw'));
      final at = const Login('me', 'pw').withAddresses({'192.168.1.20:2025'});
      await store.saveLogin(at);
      expect(await store.loadLogin(), at);
      await store.saveLogin(null);
      expect(await store.loadLogin(), isNull);
      secrets.broken = true;
      await expectLater(
        store.saveLogin(const Login('me', 'pw')),
        throwsA(isA<SecretStoreException>()),
      );
    });
  });
}
