import 'package:ductbridge_app/src/state/pending.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  final t0 = DateTime(2026, 1, 1, 12);

  test('nest builds a setAircon-shaped patch', () {
    expect(
      nest({
        'info.state': 'on',
        'zones.z01.value': 50,
        'zones.z01.state': 'open',
      }),
      {
        'info': {'state': 'on'},
        'zones': {
          'z01': {'value': 50, 'state': 'open'},
        },
      },
    );
  });

  test('a change is held until the server shows it', () {
    final p = PendingChanges()..put('info.setTemp', 22.0, t0);
    expect(
      p.reconcile({
        'info': {'setTemp': 24},
      }, t0),
      isEmpty,
    );
    expect(p.isEmpty, isFalse);
    expect(
      p.reconcile({
        'info': {'setTemp': 22},
      }, t0),
      isEmpty,
    );
    expect(p.isEmpty, isTrue);
  });

  test('a change the server never shows expires and is reported', () {
    final p = PendingChanges(ttl: const Duration(seconds: 10))
      ..put('zones.z02.state', 'open', t0);
    final ac1 = {
      'zones': {
        'z02': {'state': 'close'},
      },
    };
    expect(p.reconcile(ac1, t0.add(const Duration(seconds: 9))), isEmpty);
    expect(p.reconcile(ac1, t0.add(const Duration(seconds: 10))), [
      'zones.z02.state',
    ]);
    expect(p.isEmpty, isTrue);
  });

  test('numbers compare as JSON does', () {
    expect(sameValue(24, 24.0), isTrue);
    expect(sameValue('24', 24), isFalse);
    expect(
      lookup({
        'a': {'b': 1},
      }, 'a.b'),
      1,
    );
    expect(lookup({'a': 1}, 'a.b'), isNull);
  });
}
