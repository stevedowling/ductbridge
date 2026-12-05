import 'dart:convert';

import 'package:ductbridge_app/src/api/client.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;

import 'fake_ductbridge.dart';

class _Canned extends http.BaseClient {
  _Canned(this.code, this.body, {this.chunks = 1});
  final int code;
  final List<int> body;
  final int chunks;
  final requests = <http.BaseRequest>[];

  @override
  Future<http.StreamedResponse> send(http.BaseRequest request) async {
    requests.add(request);
    return http.StreamedResponse(
      Stream.fromIterable(List.filled(chunks, body)),
      code,
    );
  }
}

void main() {
  test('fetchSystem parses and never follows redirects', () async {
    final fake = FakeDuctbridge();
    final d = await clientFor(fake).fetchSystem();
    expect(d.aircon.zones, hasLength(4));
    final r = fake.requests.single;
    expect(r.url.toString(), 'http://192.168.1.20:2025/getSystemData');
    expect(r.followRedirects, isFalse);
  });

  test('setAircon encodes the body as the json parameter', () async {
    final fake = FakeDuctbridge();
    await clientFor(fake).setAircon({
      'zones': {
        'z01': {'name': 'Bed 1 & 2+'},
      },
    });
    final q = fake.requests.single.url.query;
    expect(q, startsWith('json=%7B'));
    expect(q, isNot(contains('+')));
    expect(q, isNot(contains(' ')));
    expect(fake.setAirconBodies.single, {
      'ac1': {
        'zones': {
          'z01': {'name': 'Bed 1 & 2+'},
        },
      },
    });
  });

  test('runScene sends the quoted id', () async {
    final fake = FakeDuctbridge();
    await clientFor(fake).runScene('s1');
    expect(fake.requests.single.url.query, 'json=%22s1%22');
  });

  test('refusal carries the reason', () async {
    final fake = FakeDuctbridge()..refuse = 'zone 3 has no temperature sensor';
    await expectLater(
      clientFor(fake).setAircon({
        'info': {'myZone': 3},
      }),
      throwsA(
        isA<RefusedException>().having(
          (e) => e.message,
          'message',
          contains('zone 3'),
        ),
      ),
    );
  });

  test('503 is not ready, with the reason', () async {
    final fake = FakeDuctbridge()..status = 503;
    await expectLater(
      clientFor(fake).fetchSystem(),
      throwsA(
        isA<NotReadyException>().having(
          (e) => e.message,
          'message',
          'unit offline',
        ),
      ),
    );
  });

  test('network errors are unreachable', () async {
    final fake = FakeDuctbridge()..offline = true;
    await expectLater(
      clientFor(fake).fetchSystem(),
      throwsA(isA<UnreachableException>()),
    );
  });

  test('non-ductbridge replies are protocol errors', () async {
    final html = _Canned(200, utf8.encode('<html></html>'));
    await expectLater(
      DuctbridgeClient(testEndpoint, httpClient: html).fetchSystem(),
      throwsA(isA<ProtocolException>()),
    );
    final other = _Canned(200, utf8.encode('{"hello":1}'));
    await expectLater(
      DuctbridgeClient(testEndpoint, httpClient: other).fetchSystem(),
      throwsA(isA<ProtocolException>()),
    );
    final redirect = _Canned(302, utf8.encode('{}'));
    await expectLater(
      DuctbridgeClient(testEndpoint, httpClient: redirect).fetchSystem(),
      throwsA(isA<ProtocolException>()),
    );
  });

  test('oversized replies are refused', () async {
    final big = _Canned(200, List.filled(1024 * 1024, 32), chunks: 3);
    await expectLater(
      DuctbridgeClient(testEndpoint, httpClient: big).fetchSystem(),
      throwsA(
        isA<ProtocolException>().having(
          (e) => e.message,
          'message',
          contains('too large'),
        ),
      ),
    );
  });
}
