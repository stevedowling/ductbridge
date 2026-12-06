import 'package:ductbridge_app/src/ui/schedule_widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'app_test.dart' show close, launch;
import 'fake_ductbridge.dart';

/// Scrolls the editor until [f] is built and on screen, then taps it.
Future<void> tapIn(WidgetTester tester, Finder f) async {
  await tester.scrollUntilVisible(
    f,
    200,
    // The editor's list (text fields scroll sideways).
    scrollable: find
        .byWidgetPredicate(
          (w) => w is Scrollable && w.axisDirection == AxisDirection.down,
        )
        .first,
  );
  await tester.ensureVisible(f);
  await tester.pumpAndSettle();
  await tester.tap(f);
  await tester.pumpAndSettle();
}

Future<void> save(WidgetTester tester) async {
  await tester.tap(find.text('Save'));
  await tester.pumpAndSettle();
}

void main() {
  test('days and times read well', () {
    expect(formatDays(0x7f), 'Every day');
    expect(formatDays(0x3e), 'Weekdays');
    expect(formatDays(0x41), 'Weekends');
    expect(formatDays(0), 'No days');
    expect(formatDays(0x0a), 'Mon, Wed');
    expect(formatClock(390), '06:30');
    expect(formatTemp(26), '26°');
    expect(formatTemp(26.5), '26.5°');
  });

  testWidgets('add, switch off, edit and delete an event', (tester) async {
    final fake = await launch(tester);
    await tester.tap(find.byTooltip('Events'));
    await tester.pumpAndSettle();
    expect(find.textContaining('No events yet'), findsOneWidget);

    await tester.tap(find.text('New event'));
    await tester.pumpAndSettle();
    // No name: refused here, nothing sent.
    await save(tester);
    expect(find.text('Give the event a name'), findsOneWidget);
    expect(fake.monitorBodies, isEmpty);

    await tester.enterText(find.byKey(const ValueKey('name')), 'Too hot');
    await tester.tap(find.byTooltip('Raise').first); // 26 → 26.5
    await tester.pump();
    await save(tester);
    expect(fake.monitorBodies, hasLength(1));
    final b = fake.monitorBodies.single;
    expect(b['id'], matches(RegExp(r'^m[0-9a-z]+$')));
    expect(b['name'], 'Too hot');
    expect(b['monitorEnabled'], isTrue);
    expect(b['activeDays'], 0x7f);
    expect((b['startTime'], b['endTime']), (0, 0));
    expect(b['events'], {
      'zoneTempEnabled': true,
      'zoneTempAirconId': 'ac1',
      'zoneTempThresholdValue': 26.5,
      'zoneTempBelowThresholdSelected': false,
    });
    expect(b['actions'], {
      'airconsEnabled': true,
      'aircons': {
        'ac1': {
          'info': {'state': 'on'},
        },
      },
    });
    // Back on the list, with the new event.
    expect(find.text('Too hot'), findsOneWidget);
    expect(find.textContaining('above 26.5°'), findsOneWidget);

    // The switch turns it off with a one-field save.
    await tester.tap(find.byType(Switch));
    await tester.pumpAndSettle();
    expect(fake.monitorBodies.last, {'id': b['id'], 'monitorEnabled': false});

    // Edit: below, weekdays only; unknown fields from another app stay.
    final stored =
        ((fake.system['myMonitors'] as Map)['monitors'] as Map)[b['id']]
            as Map<String, Object?>;
    (stored['events'] as Map)['motionEnabled'] = true;
    await tester.pump(const Duration(seconds: 5));
    await tester.tap(find.text('Too hot'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Also has: motion'), findsOneWidget);
    await tapIn(tester, find.text('Below'));
    await tapIn(tester, find.byKey(const ValueKey('day0')));
    await tapIn(tester, find.byKey(const ValueKey('day6')));
    await save(tester);
    final e = fake.monitorBodies.last;
    expect(e['id'], b['id']);
    expect(e['activeDays'], 0x3e);
    expect(e['monitorEnabled'], isFalse);
    final ev = e['events'] as Map;
    expect(ev['zoneTempBelowThresholdSelected'], isTrue);
    expect(ev['motionEnabled'], isTrue);

    // Delete.
    await tester.tap(find.text('Too hot'));
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('Delete'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(TextButton, 'Delete'));
    await tester.pumpAndSettle();
    expect(fake.monitorBodies.last, {'id': b['id'], 'name': ''});
    expect(find.textContaining('No events yet'), findsOneWidget);
    await close(tester);
  });

  testWidgets('add a scheduled scene, then set up a built-in', (tester) async {
    final fake = await launch(tester);
    await tester.tap(find.byTooltip('Scenes'));
    await tester.pumpAndSettle();
    // The built-ins are there, not set up.
    expect(find.text('MyWelcome'), findsOneWidget);
    expect(find.text('Not set up: does nothing'), findsNWidgets(4));

    await tester.tap(find.text('New scene'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('name')), 'Morning');
    await tapIn(tester, find.byKey(const ValueKey('timer')));
    await save(tester);
    final b = fake.sceneBodies.single;
    expect(b['id'], matches(RegExp(r'^s[0-9a-z]+$')));
    expect(b['name'], 'Morning');
    expect(b['aircons'], {
      'ac1': {
        'info': {'state': 'on'},
      },
    });
    expect(
      (b['timerEnabled'], b['activeDays'], b['startTime']),
      (true, 0x3e, 420),
    );
    expect(b['airconStopTimeEnabled'], isFalse);
    expect(find.text('Morning'), findsOneWidget);
    expect(find.textContaining('Weekdays at 07:00'), findsOneWidget);

    // Run it from the list.
    await tester.tap(find.byTooltip('Run Morning'));
    await tester.pumpAndSettle();
    expect(fake.scenesRun, [b['id']]);

    // MyGoodbye: name fixed, only its aircon settings are sent.
    await tester.tap(find.text('MyGoodbye'));
    await tester.pumpAndSettle();
    final name = tester.widget<TextField>(find.byKey(const ValueKey('name')));
    expect(name.enabled, isFalse);
    expect(find.text('Run on a schedule'), findsNothing);
    await tester.tap(
      find.descendant(
        of: find.byKey(const ValueKey('power')),
        matching: find.byType(DropdownButton<String>),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('Off').last);
    await tester.pumpAndSettle();
    await save(tester);
    expect(fake.sceneBodies.last, {
      'id': 's2',
      'aircons': {
        'ac1': {
          'info': {'state': 'off'},
        },
      },
    });
    await close(tester);
  });

  testWidgets('a retried save keeps the new event\'s id', (tester) async {
    final fake = await launch(tester);
    await tester.tap(find.byTooltip('Events'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('New event'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('name')), 'Hot');
    fake.refuse = 'busy';
    await save(tester);
    expect(find.text('Edit event'), findsNothing, reason: 'still the editor');
    fake.refuse = null;
    await save(tester);
    expect(fake.monitorBodies, hasLength(2));
    expect(fake.monitorBodies[0]['id'], fake.monitorBodies[1]['id']);
    await close(tester);
  });

  testWidgets('an event from another app keeps its trigger settings', (
    tester,
  ) async {
    final fake = FakeDuctbridge();
    fake.system['myMonitors'] = {
      'monitors': {
        'm9': {
          'id': 'm9',
          'name': 'Motion',
          'monitorEnabled': true,
          'activeDays': 127,
          'events': {
            'zoneTempEnabled': false,
            'zoneTempAirconId': 'ac2',
            'motionEnabled': true,
          },
          'actions': {
            'airconsEnabled': true,
            'aircons': {
              'ac2': {
                'info': {'state': 'off'},
              },
            },
          },
        },
      },
      'monitorsOrder': ['m9'],
    };
    await launch(tester, fake: fake);
    await tester.tap(find.byTooltip('Events'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Motion'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('name')), 'Motion 2');
    await save(tester);
    final ev = fake.monitorBodies.single['events'] as Map;
    expect(ev['zoneTempEnabled'], isFalse);
    expect(ev['zoneTempAirconId'], 'ac2');
    expect(ev['motionEnabled'], isTrue);
    // Its action for another aircon is kept; none is added for this one.
    expect((fake.monitorBodies.single['actions'] as Map)['aircons'], {
      'ac2': {
        'info': {'state': 'off'},
      },
    });
    await close(tester);
  });

  testWidgets('scene off time: kept without a schedule, after the start', (
    tester,
  ) async {
    final fake = FakeDuctbridge();
    final scenes =
        (fake.system['myScenes'] as Map)['scenes'] as Map<String, Object?>;
    scenes['sa'] = {
      'id': 'sa',
      'name': 'Evening',
      'timerEnabled': false,
      'activeDays': 62,
      'startTime': 450,
      'airconStopTimeEnabled': true,
      'airconStopTime': 1320,
      'aircons': {
        'ac1': {
          'info': {'state': 'on'},
        },
      },
    };
    (fake.system['myScenes'] as Map)['scenesOrder'] = ['sa'];
    // MySunset with its timer switch on but no days (as the app sends it).
    scenes['s4'] = {
      'id': 's4',
      'name': 'MySunset',
      'timerEnabled': true,
      'aircons': <String, Object?>{},
    };
    await launch(tester, fake: fake);
    await tester.tap(find.byTooltip('Scenes'));
    await tester.pumpAndSettle();

    // A name-only edit of a manual scene keeps its off time.
    await tester.tap(find.text('Evening'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('name')), 'Night');
    await save(tester);
    final b = fake.sceneBodies.last;
    expect((b['timerEnabled'], b['airconStopTimeEnabled']), (false, true));
    expect(b['airconStopTime'], 1320);
    // The schedule is off, but its stored start time is kept.
    expect(b['startTime'], 450);

    // Scheduled with the off time before the start: refused.
    await tester.tap(find.text('Night'));
    await tester.pumpAndSettle();
    await tapIn(tester, find.byKey(const ValueKey('timer')));
    // Start 07:30, off 22:00: fine.
    await save(tester);
    expect(fake.sceneBodies, hasLength(2));
    (scenes['sa'] as Map)['startTime'] = 1380;
    await tester.pump(const Duration(seconds: 5));
    await tester.tap(find.text('Night'));
    await tester.pumpAndSettle();
    await save(tester);
    expect(
      find.text('The off time must be after the start time'),
      findsOneWidget,
    );
    expect(fake.sceneBodies, hasLength(2));
    await tester.pageBack();
    await tester.pumpAndSettle();

    // MySunset saves without a days check.
    await tester.tap(find.text('MySunset'));
    await tester.pumpAndSettle();
    await tester.tap(
      find.descendant(
        of: find.byKey(const ValueKey('power')),
        matching: find.byType(DropdownButton<String>),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('On').last);
    await tester.pumpAndSettle();
    await save(tester);
    expect(fake.sceneBodies.last['id'], 's4');
    await close(tester);
  });
}
