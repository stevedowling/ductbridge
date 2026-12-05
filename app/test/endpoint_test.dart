import 'dart:io';

import 'package:ductbridge_app/src/api/endpoint.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('parseAddress', () {
    LocalEndpoint ok(String s) => parseAddress(s).endpoint!;
    String err(String s) => parseAddress(s).error!;

    test('IPv4 with and without port', () {
      expect(ok('192.168.1.20'), const LocalEndpoint(host: '192.168.1.20'));
      expect(
        ok(' 192.168.1.20:8080 '),
        const LocalEndpoint(host: '192.168.1.20', port: 8080),
      );
      expect(ok('http://10.0.0.5/'), const LocalEndpoint(host: '10.0.0.5'));
    });

    test('host names are lower-cased', () {
      expect(
        ok('DuctBridge.local'),
        const LocalEndpoint(host: 'ductbridge.local'),
      );
      expect(ok('pi'), const LocalEndpoint(host: 'pi'));
    });

    test('IPv6', () {
      expect(ok('[fe80::1]:2025'), const LocalEndpoint(host: 'fe80::1'));
      expect(ok('fd00::5'), const LocalEndpoint(host: 'fd00::5'));
    });

    test('refuses paths, credentials, other schemes and bad ports', () {
      expect(err(''), isNotEmpty);
      expect(err('https://x.local'), contains('just the address'));
      expect(err('x.local/getSystemData'), contains('just the address'));
      expect(err('user@x.local'), contains('just the address'));
      expect(err('x.local:0'), contains('Port'));
      expect(err('x.local:70000'), contains('Port'));
      expect(err('192.168.1'), contains('IPv4'));
      expect(err('bad_host'), contains('host name'));
    });

    test('label round-trips', () {
      for (final s in ['192.168.1.20', '192.168.1.20:8080', '[fe80::1]:81']) {
        expect(ok(s).label, s);
      }
    });

    test('json round-trips and rejects junk', () {
      for (final e in const [
        LocalEndpoint(host: 'pi.lan', port: 81),
        LocalEndpoint(host: 'fd00::5', port: 8080),
        LocalEndpoint(host: 'fd00::5'),
      ]) {
        expect(LocalEndpoint.fromJson(e.toJson()), e);
      }
      expect(LocalEndpoint.fromJson({'host': 'a b', 'port': 1}), isNull);
      expect(LocalEndpoint.fromJson('x'), isNull);
    });
  });

  group('isPrivateAddress', () {
    bool p(String s) => isPrivateAddress(InternetAddress(s));

    test('private ranges', () {
      for (final a in [
        '10.1.2.3',
        '172.16.0.1',
        '172.31.255.1',
        '192.168.0.1',
        '100.64.0.1',
        '127.0.0.1',
        '169.254.1.1',
        'fd12::1',
        'fe80::1',
        '::1',
        '::ffff:192.168.1.1',
      ]) {
        expect(p(a), isTrue, reason: a);
      }
    });

    test('public ranges', () {
      for (final a in [
        '8.8.8.8',
        '172.32.0.1',
        '100.128.0.1',
        '2001:4860::8888',
        '::ffff:8.8.8.8',
      ]) {
        expect(p(a), isFalse, reason: a);
      }
    });
  });

  group('checkPrivate', () {
    Resolver to(List<String> addrs) =>
        (_) async => [for (final a in addrs) InternetAddress(a)];

    test('private IP is fine without DNS', () async {
      expect(
        await checkPrivate(
          const LocalEndpoint(host: '192.168.1.2'),
          resolve: (_) => throw StateError('no DNS'),
        ),
        isNull,
      );
    });

    test('public IP is refused', () async {
      expect(
        await checkPrivate(const LocalEndpoint(host: '1.1.1.1')),
        contains('internet'),
      );
    });

    test('names must resolve only to private addresses', () async {
      const e = LocalEndpoint(host: 'pi.example.com');
      expect(await checkPrivate(e, resolve: to(['192.168.1.9'])), isNull);
      expect(
        await checkPrivate(e, resolve: to(['192.168.1.9', '1.2.3.4'])),
        contains('internet'),
      );
      expect(await checkPrivate(e, resolve: to([])), contains('find'));
      final r = await resolvePrivate(e, resolve: to(['fd00::9', '10.0.0.9']));
      expect(r.address, InternetAddress('10.0.0.9'));
      expect(
        await checkPrivate(e, resolve: (_) => throw const SocketException('x')),
        contains('find'),
      );
    });
  });
}
