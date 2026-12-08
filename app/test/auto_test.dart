import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'app_test.dart' show close, launch;
import 'fake_ductbridge.dart';

Map<String, Object?> _info(FakeDuctbridge fake) =>
    ((fake.system['aircons'] as Map)['ac1'] as Map)['info']
        as Map<String, Object?>;

Future<void> _tapAuto(WidgetTester tester, {required bool fan}) async {
  final autos = find.text('Auto');
  await tester.ensureVisible(fan ? autos.last : autos.first);
  await tester.pumpAndSettle();
  await tester.tap(fan ? autos.last : autos.first);
  await tester.pump();
  await tester.pump();
}

Future<void> _openAutoSettings(WidgetTester tester) async {
  await tester.tap(find.byTooltip('Settings'));
  await tester.pumpAndSettle();
  await tester.tap(find.text('Auto mode and fan'));
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('one Auto for mode and fan, no Smart; unit auto by default', (
    tester,
  ) async {
    final fake = await launch(tester);
    expect(find.text('Smart'), findsNothing);
    expect(find.text('Smart fan'), findsNothing);
    expect(find.text('Auto'), findsNWidgets(2));
    await _tapAuto(tester, fan: false);
    expect(fake.setAirconBodies.last, {
      'ac1': {
        'info': {'mode': 'auto'},
      },
    });
    await _tapAuto(tester, fan: true);
    expect(fake.setAirconBodies.last, {
      'ac1': {
        'info': {'fan': 'auto'},
      },
    });
    await close(tester);
  });

  testWidgets('Auto uses the room sensors when MyAuto and MyFan are on', (
    tester,
  ) async {
    final fake = FakeDuctbridge();
    _info(fake)
      ..['myAutoModeEnabled'] = true
      ..['aaAutoFanModeEnabled'] = true;
    await launch(tester, fake: fake);
    expect(find.text('Auto'), findsNWidgets(2));
    await _tapAuto(tester, fan: false);
    expect(fake.setAirconBodies.last, {
      'ac1': {
        'info': {'mode': 'myauto'},
      },
    });
    await _tapAuto(tester, fan: true);
    expect(fake.setAirconBodies.last, {
      'ac1': {
        'info': {'fan': 'autoAA'},
      },
    });
    await close(tester);
  });

  testWidgets('choosing room sensors while on Auto switches at once', (
    tester,
  ) async {
    final fake = FakeDuctbridge();
    _info(fake)
      ..['mode'] = 'auto'
      ..['fan'] = 'auto';
    await launch(tester, fake: fake);
    await _openAutoSettings(tester);
    await tester.tap(find.text('Room sensors (MyAuto)'));
    await tester.pump();
    await tester.pump();
    expect(fake.setAirconBodies.last, {
      'ac1': {
        'info': {'myAutoModeEnabled': true, 'mode': 'myauto'},
      },
    });
    await tester.pumpAndSettle();
    await tester.scrollUntilVisible(
      find.text('Room sensors (MyFan)'),
      200,
      scrollable: find.byType(Scrollable).last,
    );
    await tester.ensureVisible(find.text('Room sensors (MyFan)'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Room sensors (MyFan)'));
    await tester.pump();
    await tester.pump();
    expect(fake.setAirconBodies.last, {
      'ac1': {
        'info': {'aaAutoFanModeEnabled': true, 'fan': 'autoAA'},
      },
    });
    await close(tester);
  });

  testWidgets('choosing room sensors in another mode only sets the option', (
    tester,
  ) async {
    final fake = await launch(tester);
    await _openAutoSettings(tester);
    await tester.tap(find.text('Room sensors (MyAuto)'));
    await tester.pump();
    await tester.pump();
    expect(fake.setAirconBodies.last, {
      'ac1': {
        'info': {'myAutoModeEnabled': true},
      },
    });
    await tester.pumpAndSettle();
    expect(find.text('Cool above'), findsOneWidget);
    await close(tester);
  });

  testWidgets('back to the unit from room-sensor auto', (tester) async {
    final fake = FakeDuctbridge();
    _info(fake)
      ..['mode'] = 'myauto'
      ..['myAutoModeEnabled'] = true
      ..['fan'] = 'autoAA'
      ..['aaAutoFanModeEnabled'] = true;
    await launch(tester, fake: fake);
    await _openAutoSettings(tester);
    final units = find.text('Unit decides');
    await tester.tap(units.first);
    await tester.pump();
    await tester.pump();
    expect(fake.setAirconBodies.last, {
      'ac1': {
        'info': {'myAutoModeEnabled': false, 'mode': 'auto'},
      },
    });
    await tester.ensureVisible(units.last);
    await tester.pumpAndSettle();
    await tester.tap(units.last);
    await tester.pump();
    await tester.pump();
    expect(fake.setAirconBodies.last, {
      'ac1': {
        'info': {'aaAutoFanModeEnabled': false, 'fan': 'auto'},
      },
    });
    await close(tester);
  });

  testWidgets('the choices are radio buttons, one group each', (tester) async {
    await launch(tester);
    await _openAutoSettings(tester);
    expect(find.byType(RadioListTile<bool>), findsNWidgets(4));
    expect(find.byType(RadioGroup<bool>), findsNWidgets(2));
    await close(tester);
  });

  testWidgets('Comfort explains quiet night (info button) uses the fan', (
    tester,
  ) async {
    await launch(tester, size: const Size(1280, 1600));
    // Behind the info button, so the section stays compact.
    expect(find.textContaining('runs just the fan'), findsNothing);
    await tester.tap(find.byTooltip('About Quiet night'));
    await tester.pumpAndSettle();
    expect(find.textContaining('runs just the fan'), findsOneWidget);
    await tester.tap(find.text('OK'));
    await tester.pumpAndSettle();
    expect(find.textContaining('runs just the fan'), findsNothing);
    await close(tester);
  });

  testWidgets('no fan Auto when the unit has none and MyFan is off', (
    tester,
  ) async {
    final fake = FakeDuctbridge()
      ..capabilities = {'autoFan': false, 'autoFanRefused': false};
    await launch(tester, fake: fake);
    await tester.pumpAndSettle();
    expect(find.text('Auto'), findsOneWidget);
    await _openAutoSettings(tester);
    final unit = tester.widgetList<RadioListTile<bool>>(
      find.byType(RadioListTile<bool>),
    );
    expect(unit.where((t) => t.enabled == false), hasLength(1));
    await close(tester);
  });

  testWidgets('fan Auto is MyFan when the unit has none but MyFan is on', (
    tester,
  ) async {
    final fake = FakeDuctbridge()
      ..capabilities = {'autoFan': false, 'autoFanRefused': false};
    _info(fake)['aaAutoFanModeEnabled'] = true;
    await launch(tester, fake: fake);
    await tester.pumpAndSettle();
    expect(find.text('Auto'), findsNWidgets(2));
    await _tapAuto(tester, fan: true);
    expect(fake.setAirconBodies.last, {
      'ac1': {
        'info': {'fan': 'autoAA'},
      },
    });
    await close(tester);
  });

  testWidgets('an older ductbridge without capabilities keeps fan Auto', (
    tester,
  ) async {
    final fake = FakeDuctbridge()..capabilities = null;
    await launch(tester, fake: fake);
    await tester.pumpAndSettle();
    expect(find.text('Auto'), findsNWidgets(2));
    await close(tester);
  });

  testWidgets('MyFan not offered: no room-sensor fan choice', (tester) async {
    final fake = FakeDuctbridge();
    _info(fake).remove('aaAutoFanModeEnabled');
    await launch(tester, fake: fake);
    await _openAutoSettings(tester);
    await tester.scrollUntilVisible(
      find.text('Room-sensor fan is not offered'),
      200,
      scrollable: find.byType(Scrollable).last,
    );
    expect(find.text('Room sensors (MyFan)'), findsNothing);
    expect(find.text('Room-sensor fan is not offered'), findsOneWidget);
    await close(tester);
  });

  testWidgets('a refused automatic fan is shown', (tester) async {
    final fake = FakeDuctbridge()
      ..capabilities = {'autoFan': true, 'autoFanRefused': true};
    await launch(tester, fake: fake);
    await tester.pumpAndSettle();
    await _openAutoSettings(tester);
    await tester.scrollUntilVisible(
      find.text('The unit refused automatic fan'),
      200,
      scrollable: find.byType(Scrollable).last,
    );
    expect(find.text('The unit refused automatic fan'), findsOneWidget);
    await close(tester);
  });
}
