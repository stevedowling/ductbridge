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

  Map<String, Object?> temp(num t) => {
    'info': {'setTemp': t},
  };

  test('a change is held until an acknowledged poll shows it', () {
    final p = PendingChanges();
    final g = p.put('info.setTemp', 22.0);
    // Not acknowledged yet: even a matching report does not count.
    expect(p.reconcile(temp(22), pollMark: p.mark(), now: t0), isEmpty);
    expect(p.isEmpty, isFalse);
    // A poll started before the acknowledgement does not count either.
    final early = p.mark();
    p.acked({'info.setTemp': g}, t0);
    expect(p.reconcile(temp(22), pollMark: early, now: t0), isEmpty);
    expect(p.isEmpty, isFalse);
    expect(p.reconcile(temp(24), pollMark: p.mark(), now: t0), isEmpty);
    expect(p.isEmpty, isFalse);
    expect(p.reconcile(temp(22), pollMark: p.mark(), now: t0), isEmpty);
    expect(p.isEmpty, isTrue);
  });

  test('on, then off while the first request is out: old reports do not '
      'clear the newer choice', () {
    final p = PendingChanges();
    final on = p.put('info.state', 'on');
    final off = p.put('info.state', 'off');
    p.acked({'info.state': on}, t0);
    // The box still says off (from before), but "off" was never acked.
    final ac1 = {
      'info': {'state': 'off'},
    };
    expect(p.reconcile(ac1, pollMark: p.mark(), now: t0), isEmpty);
    expect(p.patch(), {
      'info': {'state': 'off'},
    });
    p.acked({'info.state': off}, t0);
    expect(p.reconcile(ac1, pollMark: p.mark(), now: t0), isEmpty);
    expect(p.isEmpty, isTrue);
  });

  test('a failed request rolls back only its own changes', () {
    final p = PendingChanges();
    final first = p.put('info.setTemp', 23.5);
    p.put('info.setTemp', 23.0);
    p.rollBack({'info.setTemp': first});
    expect(p.patch(), temp(23.0));
  });

  test('an acknowledged change the server never shows expires', () {
    final p = PendingChanges(ttl: const Duration(seconds: 10));
    final g = p.put('zones.z02.state', 'open');
    final ac1 = {
      'zones': {
        'z02': {'state': 'close'},
      },
    };
    // Unacknowledged changes never expire on their own.
    expect(
      p.reconcile(
        ac1,
        pollMark: p.mark(),
        now: t0.add(const Duration(hours: 1)),
      ),
      isEmpty,
    );
    p.acked({'zones.z02.state': g}, t0);
    expect(
      p.reconcile(
        ac1,
        pollMark: p.mark(),
        now: t0.add(const Duration(seconds: 9)),
      ),
      isEmpty,
    );
    expect(
      p.reconcile(
        ac1,
        pollMark: p.mark(),
        now: t0.add(const Duration(seconds: 10)),
      ),
      ['zones.z02.state'],
    );
    expect(p.isEmpty, isTrue);
  });

  test('a scene supersedes changes made before it, not after', () {
    final p = PendingChanges();
    p.put('info.setTemp', 25.0);
    final mark = p.mark();
    p.put('info.fan', 'high');
    p.dropBefore(mark);
    expect(p.patch(), {
      'info': {'fan': 'high'},
    });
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
