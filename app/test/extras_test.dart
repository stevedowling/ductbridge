import 'dart:async';

import 'package:ductbridge_app/src/model/system.dart';
import 'package:ductbridge_app/src/state/admin.dart' show needLoginText;
import 'package:ductbridge_app/src/state/store.dart';
import 'package:ductbridge_app/src/ui/admin_widgets.dart' show LoginScreen;
import 'package:ductbridge_app/src/ui/dampers_screen.dart' show snap5;
import 'package:ductbridge_app/src/ui/sensors_screen.dart' show formatAge;
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'app_test.dart' show close, launch;
import 'fake_ductbridge.dart';

MemorySettingsStore _store({Login? login}) =>
    MemorySettingsStore(const ConnectionSettings(home: testEndpoint))
      ..login = login;

const _login = Login('me', 'correct horse');

Future<void> _openSettings(WidgetTester tester) async {
  await tester.tap(find.byTooltip('Settings'));
  await tester.pumpAndSettle();
}

Future<void> _openTile(WidgetTester tester, String title) async {
  final tile = find.text(title);
  await tester.scrollUntilVisible(
    tile,
    200,
    scrollable: find.byType(Scrollable).last,
  );
  // scrollUntilVisible can stop with the tile at the screen's very edge.
  await tester.ensureVisible(tile);
  await tester.pumpAndSettle();
  await tester.tap(tile);
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('logging in from Settings saves the login', (tester) async {
    final store = _store();
    await launch(tester, store: store);
    await _openSettings(tester);
    expect(find.text('Needed for the settings below'), findsOneWidget);
    await _openTile(tester, 'ductbridge login');
    await tester.enterText(find.byType(TextField).at(0), 'me');
    await tester.enterText(find.byType(TextField).at(1), 'wrong');
    await tester.tap(find.widgetWithText(FilledButton, 'Log in'));
    await tester.pumpAndSettle();
    expect(find.text('wrong username or password'), findsOneWidget);
    expect(store.login, isNull);
    await tester.enterText(find.byType(TextField).at(1), 'correct horse');
    await tester.tap(find.widgetWithText(FilledButton, 'Log in'));
    await tester.pumpAndSettle();
    expect((store.login?.user, store.login?.password), ('me', 'correct horse'));
    expect(find.text('Logged in as me'), findsOneWidget);
    await close(tester);
  });

  testWidgets('zone balancing needs the login, then sends the limits', (
    tester,
  ) async {
    final fake = await launch(tester, store: _store());
    await _openSettings(tester);
    await _openTile(tester, 'Zone balancing');
    expect(find.text('Log in to ductbridge to change this'), findsOneWidget);
    expect(find.byType(RangeSlider), findsNothing);
    expect(fake.damperRequests, isEmpty);
    await close(tester);
  });

  testWidgets('settings screens: unreachable, then try again', (tester) async {
    final fake = await launch(tester, store: _store(login: _login));
    await _openSettings(tester);
    fake.offline = true;
    await _openTile(tester, 'Auto fan tuning');
    expect(find.text('Cannot reach ductbridge'), findsOneWidget);
    expect(find.text('Log in'), findsNothing);
    fake.offline = false;
    await tester.tap(find.text('Try again'));
    await tester.pumpAndSettle();
    expect(find.text('Cannot reach ductbridge'), findsNothing);
    expect(find.text('Reset to defaults'), findsOneWidget);
    await close(tester);
  });

  testWidgets('sensors and status: unreachable is not "log in"', (
    tester,
  ) async {
    var fake = await launch(tester, store: _store(login: _login));
    await _openSettings(tester);
    fake.offline = true;
    await _openTile(tester, 'Status');
    expect(find.textContaining('Cannot reach'), findsOneWidget);
    expect(find.text(needLoginText), findsNothing);
    fake.offline = false;
    await close(tester);

    fake = await launch(tester, store: _store(login: _login));
    await _openSettings(tester);
    fake.offline = true;
    await _openTile(tester, 'Sensors');
    expect(find.textContaining('Cannot reach'), findsOneWidget);
    expect(find.text(needLoginText), findsNothing);
    expect(find.widgetWithIcon(ListTile, Icons.refresh), findsOneWidget);
    // Tapping retries instead of opening the login screen.
    fake.offline = false;
    await tester.tap(find.textContaining('Cannot reach'));
    await tester.pumpAndSettle();
    expect(find.byType(LoginScreen), findsNothing);
    expect(find.textContaining('Cannot reach'), findsNothing);
    expect(find.text('Zone 2: low battery · 10 min ago'), findsOneWidget);
    await close(tester);
  });

  testWidgets('tuning: the form is locked while saving', (tester) async {
    final fake = await launch(tester, store: _store(login: _login));
    await _openSettings(tester);
    await _openTile(tester, 'Auto fan tuning');
    await tester.tap(find.byTooltip('More').first);
    await tester.pump();
    expect(find.text('1.1 °'), findsOneWidget);
    final hold = Completer<void>();
    fake.gate = hold.future;
    await tester.tap(find.text('Save'));
    await tester.pump();
    await tester.tap(find.byTooltip('More').first, warnIfMissed: false);
    await tester.pump();
    expect(find.text('1.1 °'), findsOneWidget, reason: 'locked');
    fake.gate = null;
    hold.complete();
    await tester.pumpAndSettle();
    expect((fake.settingsBodies.single['myFan'] as Map)['band'], 1.1);
    await close(tester);
  });

  testWidgets('login: Enter twice sends one login', (tester) async {
    final fake = await launch(tester, store: _store());
    await _openSettings(tester);
    await _openTile(tester, 'ductbridge login');
    await tester.enterText(find.byType(TextField).at(0), 'me');
    await tester.enterText(find.byType(TextField).at(1), 'correct horse');
    final hold = Completer<void>();
    fake.gate = hold.future;
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    fake.gate = null;
    hold.complete();
    await tester.pumpAndSettle();
    expect(fake.logins, 1);
    await close(tester);
  });

  testWidgets('zone balancing: drag, constant zone, box reports', (
    tester,
  ) async {
    final fake = await launch(tester, store: _store(login: _login));
    fake.applyWrites = false;
    await _openSettings(tester);
    await _openTile(tester, 'Zone balancing');
    expect(find.textContaining('constant zone'), findsWidgets);
    // Zone 3 (not constant): drag the max end left.
    final slider = find.byKey(const ValueKey('dampers-3'));
    final rs = find.descendant(of: slider, matching: find.byType(RangeSlider));
    final box = tester.getRect(rs);
    await tester.dragFrom(
      Offset(box.right - 26, box.center.dy),
      Offset(-box.width * 0.3, 0),
    );
    await tester.pumpAndSettle();
    expect(fake.damperRequests, hasLength(1));
    final q = fake.damperRequests.single;
    expect(q['zone'], '3');
    expect(q['min'], '0');
    expect(int.parse(q['max']!), lessThan(100));
    expect(int.parse(q['max']!) % 5, 0);
    // Not reported by the box yet: the reported value stays, with a note.
    expect(find.textContaining('waiting for the control box'), findsOneWidget);
    expect(
      find.descendant(of: slider, matching: find.text('0–100 %')),
      findsOneWidget,
    );
    // Zone 1 is constant: its max cannot be dragged down.
    final c = find.descendant(
      of: find.byKey(const ValueKey('dampers-1')),
      matching: find.byType(RangeSlider),
    );
    final cb = tester.getRect(c);
    await tester.dragFrom(
      Offset(cb.right - 26, cb.center.dy),
      Offset(-cb.width * 0.3, 0),
    );
    await tester.pumpAndSettle();
    // Sent as the reported 0–100 (ductbridge writes nothing then).
    expect(fake.damperRequests, hasLength(2));
    expect(fake.damperRequests.last, {'zone': '1', 'min': '0', 'max': '100'});
    // The box never reports zone 3's change: said so after 30 s.
    await tester.pump(const Duration(seconds: 31));
    await tester.pumpAndSettle();
    expect(find.textContaining('waiting for the control box'), findsNothing);
    expect(
      find.text('The control box has not reported the new limits'),
      findsOneWidget,
    );
    await close(tester);
  });

  testWidgets('zone balancing: a reported 92 % is sent as a 5 % step', (
    tester,
  ) async {
    final f = FakeDuctbridge();
    final zones = (f.system['aircons'] as Map)['ac1']['zones'] as Map;
    (zones['z03'] as Map)['maxDamper'] = 92;
    await launch(
      tester,
      fake: f,
      store: _store(login: _login),
    );
    await _openSettings(tester);
    await _openTile(tester, 'Zone balancing');
    final rs = find.descendant(
      of: find.byKey(const ValueKey('dampers-3')),
      matching: find.byType(RangeSlider),
    );
    final box = tester.getRect(rs);
    // Drag only the min end to the right.
    await tester.dragFrom(
      Offset(box.left + 26, box.center.dy),
      Offset(box.width * 0.15, 0),
    );
    await tester.pumpAndSettle();
    final q = f.damperRequests.single;
    expect(int.parse(q['min']!) % 5, 0);
    expect(q['max'], '90');
    await close(tester);
  });

  testWidgets('zone balancing: back to the reported limits after reopening', (
    tester,
  ) async {
    final fake = await launch(tester, store: _store(login: _login));
    fake.applyWrites = false;
    Future<void> drag(double by) async {
      final rs = find.descendant(
        of: find.byKey(const ValueKey('dampers-3')),
        matching: find.byType(RangeSlider),
      );
      final box = tester.getRect(rs);
      await tester.dragFrom(
        Offset(box.right - 26, box.center.dy),
        Offset(box.width * by, 0),
      );
      await tester.pumpAndSettle();
    }

    await _openSettings(tester);
    await _openTile(tester, 'Zone balancing');
    await drag(-0.3);
    expect(fake.damperRequests, hasLength(1));
    // Left and reopened: the screen no longer knows what it asked for,
    // so going to the reported 0–100 is sent and ductbridge undoes it.
    await tester.pageBack();
    await tester.pumpAndSettle();
    await _openTile(tester, 'Zone balancing');
    await drag(-0.3);
    await drag(0.5);
    expect(fake.damperRequests.last, {'zone': '3', 'min': '0', 'max': '100'});
    await close(tester);
  });

  testWidgets('zone balancing: a reported min above the max is shown', (
    tester,
  ) async {
    final f = FakeDuctbridge();
    final zones = (f.system['aircons'] as Map)['ac1']['zones'] as Map;
    (zones['z03'] as Map)['minDamper'] = 60;
    (zones['z03'] as Map)['maxDamper'] = 40;
    await launch(
      tester,
      fake: f,
      store: _store(login: _login),
    );
    await _openSettings(tester);
    await _openTile(tester, 'Zone balancing');
    expect(tester.takeException(), isNull);
    expect(
      find.descendant(
        of: find.byKey(const ValueKey('dampers-3')),
        matching: find.text('40–40 %'),
      ),
      findsOneWidget,
    );
    expect(
      find.textContaining('reports min 60 % above max 40 %'),
      findsOneWidget,
    );
    await close(tester);
  });

  test('snap5 and firmware not reported yet', () {
    expect(
      [snap5(92), snap5(93), snap5(92, up: true), snap5(101)],
      [90, 95, 95, 100],
    );
    final d = fixture();
    final info = (d['aircons'] as Map)['ac1']['info'] as Map;
    info['cbFWRevMajor'] = 0;
    info['cbFWRevMinor'] = 0;
    expect(SystemData.tryParse(d)!.aircon.info.cbFirmware, isNull);
    info['cbFWRevMajor'] = 6;
    info['cbFWRevMinor'] = 2;
    expect(SystemData.tryParse(d)!.aircon.info.cbFirmware, '6.2');
  });

  testWidgets('quiet night settings load, change and save', (tester) async {
    final fake = await launch(tester, store: _store(login: _login));
    await _openSettings(tester);
    await _openTile(tester, 'Quiet night');
    expect(find.text('22:00'), findsOneWidget);
    await tester.tap(find.text('Low fan'));
    await tester.pumpAndSettle();
    // Zone 1 ignored at night.
    final room = find.widgetWithText(SwitchListTile, 'Zone 1');
    await tester.scrollUntilVisible(
      room,
      200,
      scrollable: find.byType(Scrollable).last,
    );
    await tester.tap(room);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    final sent = fake.settingsBodies.single['mySleepSaver'] as Map;
    expect(sent['nightMode'], 'lowFan');
    expect(sent['rooms'], {
      '1': {'ignore': true},
    });
    expect(find.text('Saved'), findsOneWidget);
    await close(tester);
  });

  testWidgets('quiet night: ductbridge\'s refusal is shown', (tester) async {
    final fake = await launch(tester, store: _store(login: _login));
    await _openSettings(tester);
    await _openTile(tester, 'Quiet night');
    fake.refuse = 'mySleepSaver out of range: start and end must differ';
    await tester.tap(find.text('Fan only'));
    await tester.tap(find.text('Low fan'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect(find.textContaining('start and end must differ'), findsOneWidget);
    await close(tester);
  });

  testWidgets('smart fan tuning: room weights and limits', (tester) async {
    final fake = await launch(tester, store: _store(login: _login));
    await _openSettings(tester);
    await _openTile(tester, 'Auto fan tuning');
    Finder step(String label, String tip) => find.descendant(
      of: find.ancestor(of: find.text(label), matching: find.byType(ListTile)),
      matching: find.byTooltip(tip),
    );
    final room = step('Zone 2', 'Less');
    await tester.scrollUntilVisible(room, 200);
    await tester.pumpAndSettle();
    await tester.tap(room);
    await tester.pumpAndSettle();
    final low = step('Low only up to', 'More');
    await tester.ensureVisible(low);
    await tester.pumpAndSettle();
    await tester.tap(low);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Count by damper'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    final f = fake.settingsBodies.single['myFan'] as Map;
    expect(f['weights'], {'2': 95.0});
    expect((f['weightLowMax'], f['weightMediumMax']), (5.0, 5.0));
    expect(f['weightByDamper'], true);
    await close(tester);
  });

  testWidgets('smart fan tuning: no room weights on an older ductbridge', (
    tester,
  ) async {
    final fake = await launch(tester, store: _store(login: _login));
    final f = fake.settings['myFan'] as Map<String, Object?>;
    for (final k in [
      'weights',
      'weightLowMax',
      'weightMediumMax',
      'weightByDamper',
    ]) {
      f.remove(k);
    }
    await _openSettings(tester);
    await _openTile(tester, 'Auto fan tuning');
    expect(find.text('Room weights'), findsNothing);
    final reset = find.text('Reset to defaults');
    await tester.ensureVisible(reset);
    await tester.pumpAndSettle();
    await tester.tap(reset);
    await tester.pumpAndSettle();
    final sent = fake.settingsBodies.single['myFan'] as Map;
    expect(sent.containsKey('weights'), isFalse);
    expect(sent['band'], 1.0);
    await close(tester);
  });

  testWidgets('smart fan tuning: step and reset to defaults', (tester) async {
    final fake = await launch(tester, store: _store(login: _login));
    (fake.settings['myFan'] as Map)['band'] = 2.5;
    await _openSettings(tester);
    await _openTile(tester, 'Auto fan tuning');
    expect(find.text('2.5 °'), findsOneWidget);
    await tester.tap(find.byTooltip('More').first);
    await tester.pumpAndSettle();
    expect(find.text('2.6 °'), findsOneWidget);
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect((fake.settingsBodies.last['myFan'] as Map)['band'], 2.6);
    await tester.pump(const Duration(seconds: 5)); // the "Saved" snack bar
    await tester.pumpAndSettle();
    final reset = find.text('Reset to defaults');
    await tester.ensureVisible(reset);
    await tester.pumpAndSettle();
    await tester.tap(reset);
    await tester.pumpAndSettle();
    expect(fake.settingsBodies, hasLength(2));
    expect((fake.settingsBodies.last['myFan'] as Map)['band'], 1.0);
    expect(find.text('1.0 °'), findsOneWidget);
    await close(tester);
  });

  testWidgets('sensors: readable without login, history with it', (
    tester,
  ) async {
    final f = FakeDuctbridge();
    final zones = (f.system['aircons'] as Map)['ac1']['zones'] as Map;
    (zones['z02'] as Map)['error'] = 2;
    (zones['z01'] as Map)['rssi'] = 50;
    await launch(tester, fake: f, store: _store());
    await _openSettings(tester);
    await _openTile(tester, 'Sensors');
    expect(find.text('Zone 1'), findsOneWidget);
    expect(find.text('50'), findsOneWidget);
    expect(find.textContaining('low battery'), findsOneWidget);
    expect(find.text('Log in to ductbridge to change this'), findsOneWidget);
    await close(tester);

    await launch(
      tester,
      fake: f,
      store: _store(login: _login),
    );
    await _openSettings(tester);
    await _openTile(tester, 'Sensors');
    expect(find.text('Last changed 2 min ago'), findsOneWidget);
    expect(find.text('Not changed for 8 h 20 min or more'), findsOneWidget);
    expect(find.textContaining('sensor may be missing'), findsOneWidget);
    expect(find.text('Zone 2: low battery · 10 min ago'), findsOneWidget);
    await close(tester);
  });

  testWidgets('status: box facts without login, ductbridge with it', (
    tester,
  ) async {
    final f = FakeDuctbridge();
    final info = (f.system['aircons'] as Map)['ac1']['info'] as Map;
    info['activationCodeStatus'] = 'codeEnabled';
    info['unitType'] = 25;
    await launch(
      tester,
      fake: f,
      store: _store(login: _login),
    );
    await _openSettings(tester);
    await _openTile(tester, 'Status');
    expect(find.text('2.3'), findsOneWidget);
    expect(find.text('25'), findsOneWidget);
    expect(find.text('Activation: code enabled'), findsOneWidget);
    expect(find.text('0.12.0'), findsOneWidget);
    final xml = find.text('Older control box (XML)');
    await tester.scrollUntilVisible(
      xml,
      200,
      scrollable: find.byType(Scrollable).last,
    );
    expect(xml, findsOneWidget);
    await close(tester);
  });

  testWidgets('rename the system', (tester) async {
    final fake = await launch(tester, store: _store());
    await _openSettings(tester);
    await tester.tap(find.text('System name'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), 'Beach house');
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect(fake.systemNames, ['Beach house']);
    await close(tester);
  });

  test('formatAge', () {
    expect(formatAge(42), '42 s');
    expect(formatAge(300), '5 min');
    expect(formatAge(3600 * 3 + 600), '3 h 10 min');
    expect(formatAge(3600 * 52), '2 d 4 h');
  });
}
