import 'dart:async';
import 'dart:io';

import 'package:ductbridge_app/src/app.dart';
import 'package:ductbridge_app/src/api/client.dart';
import 'package:ductbridge_app/src/model/system.dart';
import 'package:ductbridge_app/src/state/controller.dart';
import 'package:ductbridge_app/src/state/store.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'fake_ductbridge.dart';

Future<FakeDuctbridge> launch(
  WidgetTester tester, {
  FakeDuctbridge? fake,
  SettingsStore? store,
  Size size = const Size(400, 860),
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final f = fake ?? FakeDuctbridge();
  await tester.pumpWidget(
    DuctbridgeApp(
      store:
          store ??
          MemorySettingsStore(const ConnectionSettings(home: testEndpoint)),
      clientFactory: (e, {timeout = const Duration(seconds: 8)}) =>
          DuctbridgeClient(e, httpClient: f, timeout: timeout),
      resolve: (_) async => [InternetAddress('192.168.1.20')],
    ),
  );
  await tester.pump();
  await tester.pump();
  return f;
}

/// Unmounts the app so its poll timer stops.
Future<void> close(WidgetTester tester) async {
  await tester.pumpWidget(const SizedBox());
  await tester.pump(const Duration(seconds: 5));
}

void main() {
  testWidgets('remote only: set up Cloudflare Access from first launch', (
    tester,
  ) async {
    final store = MemorySettingsStore();
    final fake = await launch(tester, store: store);
    await tester.tap(find.text('Away from home? Set up remote access'));
    await tester.pumpAndSettle();
    expect(find.text('Remote access'), findsOneWidget);

    final fields = find.byType(TextField);
    await tester.enterText(fields.at(0), 'http://aircon.example.com');
    await tester.enterText(fields.at(1), 'abc.access');
    await tester.enterText(fields.at(2), 'cfast_secret');
    await tester.tap(find.text('Test and save'));
    await tester.pump();
    expect(find.textContaining('Must be https'), findsOneWidget);
    expect(fake.requests, isEmpty);

    await tester.enterText(fields.at(0), 'aircon.example.com');
    await tester.tap(find.text('Test and save'));
    await tester.pump();
    await tester.pump();
    await tester.pumpAndSettle(const Duration(milliseconds: 100));
    expect(store.settings.remote?.clientSecret, 'cfast_secret');
    expect(store.settings.home, isNull);
    expect(find.text('Zone 1'), findsOneWidget);
    expect(find.byTooltip('Connected through Cloudflare'), findsOneWidget);
    expect(
      fake.requests.last.headers['CF-Access-Client-Secret'],
      'cfast_secret',
    );
    await close(tester);
  });

  testWidgets('leaving remote setup during the test saves nothing', (
    tester,
  ) async {
    final store = MemorySettingsStore();
    final gate = Completer<void>();
    final fake = FakeDuctbridge()..gate = gate.future;
    await launch(tester, store: store, fake: fake);
    await tester.tap(find.text('Away from home? Set up remote access'));
    await tester.pumpAndSettle();
    final fields = find.byType(TextField);
    await tester.enterText(fields.at(0), 'aircon.example.com');
    await tester.enterText(fields.at(1), 'abc.access');
    await tester.enterText(fields.at(2), 'cfast_secret');
    await tester.tap(find.text('Test and save'));
    await tester.pump();
    await tester.pageBack();
    await tester.pumpAndSettle();
    gate.complete();
    await tester.pumpAndSettle();
    expect(store.settings.remote, isNull);
    expect(find.text('Connect to ductbridge'), findsOneWidget);
    await close(tester);
  });

  testWidgets('remote setup reports a missing keyring', (tester) async {
    final store = MemorySettingsStore(
      const ConnectionSettings(home: testEndpoint),
    )..secretsBroken = true;
    await launch(tester, store: store);
    await tester.tap(find.byTooltip('Settings'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Remote access'));
    await tester.pumpAndSettle();
    final fields = find.byType(TextField);
    await tester.enterText(fields.at(0), 'aircon.example.com');
    await tester.enterText(fields.at(1), 'abc.access');
    await tester.enterText(fields.at(2), 'cfast_secret');
    await tester.tap(find.text('Test and save'));
    await tester.pumpAndSettle(const Duration(milliseconds: 100));
    expect(find.textContaining('Could not store the token'), findsOneWidget);
    expect(store.settings.remote, isNull);
    await close(tester);
  });

  testWidgets('first launch: connect, then control', (tester) async {
    final store = MemorySettingsStore();
    await launch(tester, store: store);
    expect(find.text('Connect to ductbridge'), findsOneWidget);

    await tester.enterText(find.byType(TextField), 'http://8.8.8.8');
    await tester.tap(find.text('Connect'));
    await tester.pumpAndSettle();
    expect(find.textContaining('on the internet'), findsOneWidget);
    expect(store.settings.home, isNull);

    await tester.enterText(find.byType(TextField), '192.168.1.20');
    await tester.tap(find.text('Connect'));
    await tester.pump();
    await tester.pump();
    await tester.pump();
    expect(store.settings.home, testEndpoint);
    expect(find.text('Zone 1'), findsOneWidget);
    expect(find.text('24.0°'), findsOneWidget);
    await close(tester);
  });

  testWidgets('power shows at once and is sent', (tester) async {
    final fake = await launch(tester);
    fake.applyWrites = false;
    expect(find.text('Off'), findsOneWidget);
    await tester.tap(find.byTooltip('Turn on'));
    await tester.pump();
    expect(find.text('Cooling'), findsOneWidget);
    await tester.pump();
    expect(fake.setAirconBodies.single, {
      'ac1': {
        'info': {'state': 'on'},
      },
    });
    // Still unconfirmed after a poll: the user's choice stays shown.
    await tester.pump(const Duration(seconds: 5));
    expect(find.text('Cooling'), findsOneWidget);
    await close(tester);
  });

  testWidgets('setpoint taps are debounced into one request', (tester) async {
    final fake = await launch(tester);
    for (var i = 0; i < 3; i++) {
      await tester.tap(find.byTooltip('Cooler'));
      await tester.pump(const Duration(milliseconds: 100));
    }
    expect(find.text('22.5°'), findsOneWidget);
    expect(fake.setAirconBodies, isEmpty);
    await tester.pump(const Duration(seconds: 1));
    expect(fake.setAirconBodies.single, {
      'ac1': {
        'info': {'setTemp': 22.5},
      },
    });
    await close(tester);
  });

  testWidgets('a refusal reverts and says why', (tester) async {
    final fake = await launch(tester);
    fake.refuse = 'this system has no fresh air';
    await tester.scrollUntilVisible(
      find.text('Fresh air'),
      200,
      scrollable: find.byType(Scrollable).first,
    );
    await tester.ensureVisible(find.text('Fresh air'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(SwitchListTile, 'Fresh air'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 500));
    expect(find.textContaining('no fresh air'), findsOneWidget);
    final tile = tester.widget<SwitchListTile>(
      find.widgetWithText(SwitchListTile, 'Fresh air'),
    );
    expect(tile.value, isFalse);
    await close(tester);
  });

  testWidgets('zones: open, MyZone and percent', (tester) async {
    final fake = await launch(tester);
    // Zone 4 is closed.
    await tester.tap(find.byType(Switch).at(3));
    await tester.pump();
    await tester.pump();
    expect(fake.setAirconBodies.last, {
      'ac1': {
        'zones': {
          'z04': {'state': 'open'},
        },
      },
    });
    await tester.tap(
      find
          .byTooltip('Make this room MyZone (the unit follows its temperature)')
          .first,
    );
    await tester.pump();
    await tester.pump();
    expect(fake.setAirconBodies.last, {
      'ac1': {
        'info': {'myZone': 1},
      },
    });
    await close(tester);
  });

  testWidgets('MyZone can be moved, not switched off or closed', (
    tester,
  ) async {
    final fake = FakeDuctbridge();
    ((fake.system['aircons'] as Map)['ac1'] as Map)['info']['myZone'] = 1;
    await launch(tester, fake: fake);
    final sent = fake.setAirconBodies.length;
    // Zone 1 is MyZone: its open switch and its MyZone button do nothing.
    final zone1 = tester.widget<Switch>(find.byType(Switch).first);
    expect(zone1.value, isTrue);
    expect(zone1.onChanged, isNull);
    final mine = tester.widget<IconButton>(
      find.ancestor(
        of: find.byIcon(Icons.my_location),
        matching: find.byType(IconButton),
      ),
    );
    expect(mine.onPressed, isNull);
    expect(fake.setAirconBodies.length, sent);
    // Another sensor room can become MyZone, and zone 2 can be closed.
    expect(
      tester.widget<Switch>(find.byType(Switch).at(1)).onChanged,
      isNotNull,
    );
    await tester.tap(
      find
          .byTooltip('Make this room MyZone (the unit follows its temperature)')
          .first,
    );
    await tester.pump();
    await tester.pump();
    expect(fake.setAirconBodies.last, {
      'ac1': {
        'info': {'myZone': 2},
      },
    });
    await close(tester);
  });

  // (settings on top of the fixture, whether MyZone can be moved)
  for (final (info, movable) in <(Map<String, Object>, bool)>[
    ({'mode': 'cool'}, true),
    ({'mode': 'heat'}, true),
    ({'mode': 'auto'}, true),
    ({'mode': 'vent'}, true),
    ({'mode': 'dry'}, true),
    ({'mode': 'vent', 'state': 'off'}, true),
    ({'mode': 'myauto'}, false),
    ({'mode': 'myauto', 'state': 'off'}, true),
    ({'mode': 'cool', 'climateControlModeEnabled': true}, false),
    ({'mode': 'heat', 'climateControlModeEnabled': true}, false),
    ({'mode': 'vent', 'climateControlModeEnabled': true}, true),
    ({'mode': 'cool', 'climateControlModeEnabled': true, 'state': 'off'}, true),
    (
      {
        'mode': 'cool',
        'climateControlModeEnabled': true,
        'quietNightModeIsRunning': true,
      },
      true,
    ),
  ]) {
    testWidgets('MyZone ${movable ? 'can' : 'cannot'} be moved: $info', (
      tester,
    ) async {
      final fake = FakeDuctbridge();
      (((fake.system['aircons'] as Map)['ac1'] as Map)['info'] as Map).addAll(
        <String, Object?>{'state': 'on', 'myZone': 1, ...info},
      );
      await launch(tester, fake: fake);
      final other = tester.widget<IconButton>(
        find
            .ancestor(
              of: find.byIcon(Icons.location_searching),
              matching: find.byType(IconButton),
            )
            .first,
      );
      expect(other.onPressed, movable ? isNotNull : isNull);
      await close(tester);
    });
  }

  testWidgets('lost connection shows a banner and keeps the data', (
    tester,
  ) async {
    final fake = await launch(tester);
    fake.offline = true;
    await tester.pump(const Duration(seconds: 5));
    await tester.pump();
    expect(find.text('Connection lost'), findsOneWidget);
    expect(find.text('Zone 1'), findsOneWidget);
    fake.offline = false;
    await tester.pump(const Duration(seconds: 5));
    await tester.pump();
    expect(find.text('Connection lost'), findsNothing);
    await close(tester);
  });

  testWidgets('timers sheet sets an off timer', (tester) async {
    final fake = await launch(tester);
    await tester.tap(find.text('Turn on later'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('2 h').last);
    await tester.pump();
    await tester.pump();
    expect(fake.setAirconBodies.last, {
      'ac1': {
        'info': {'countDownToOff': 120},
      },
    });
    await close(tester);
  });

  testWidgets('a scene waits for a setpoint edit still debouncing', (
    tester,
  ) async {
    final fake = FakeDuctbridge();
    final c = AirconController(clientFor(fake));
    await c.refresh();
    c.setSetTemp(25);
    unawaited(
      c.runScene(const Scene(id: 'sa', name: 'Evening', builtIn: false)),
    );
    await tester.pump(const Duration(seconds: 2));
    final paths = [
      for (final r in fake.requests)
        if (r.url.path != '/getSystemData' &&
            r.url.path != '/ductbridge/capabilities')
          r.url.path,
    ];
    expect(paths, ['/setAircon', '/runScene']);
    c.dispose();
    await tester.pump(const Duration(seconds: 2));
  });

  testWidgets('after a scene, earlier edits stop overriding the report', (
    tester,
  ) async {
    final fake = FakeDuctbridge()..applyWrites = false;
    final c = AirconController(clientFor(fake));
    await c.refresh();
    c.setSetTemp(25);
    expect(c.data!.aircon.info.setTemp, 25);
    unawaited(
      c.runScene(const Scene(id: 'sa', name: 'Evening', builtIn: false)),
    );
    await tester.pump(const Duration(seconds: 2));
    expect(c.data!.aircon.info.setTemp, 24);
    c.dispose();
    await tester.pump(const Duration(seconds: 2));
  });

  testWidgets('offline: still scrolls, and a change says why it was not sent', (
    tester,
  ) async {
    final fake = await launch(tester);
    fake.offline = true;
    await tester.pump(const Duration(seconds: 5));
    await tester.pump();
    final before = fake.requests.length;
    await tester.scrollUntilVisible(
      find.text('Fresh air'),
      200,
      scrollable: find.byType(Scrollable).first,
    );
    await tester.ensureVisible(find.text('Fresh air'));
    await tester.pumpAndSettle();
    await tester.tap(find.widgetWithText(SwitchListTile, 'Fresh air'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 500));
    expect(find.text('Not connected to ductbridge'), findsOneWidget);
    expect(
      fake.requests.skip(before).where((r) => r.url.path != '/getSystemData'),
      isEmpty,
    );
    await close(tester);
  });

  testWidgets('smart auto: zones show the shared target, not their own', (
    tester,
  ) async {
    final fake = FakeDuctbridge();
    final info = ((fake.system['aircons'] as Map)['ac1'] as Map)['info'] as Map;
    info['mode'] = 'myauto';
    info['myAutoModeEnabled'] = true;
    await launch(tester, fake: fake, size: const Size(1280, 800));
    expect(find.byTooltip('Zone 1: warmer'), findsNothing);
    expect(find.textContaining('· auto'), findsNWidgets(2));
    await close(tester);
  });

  testWidgets('zone switches are labelled with the zone', (tester) async {
    final handle = tester.ensureSemantics();
    await launch(tester, size: const Size(1280, 800));
    expect(find.bySemanticsLabel(RegExp('Zone 3 open')), findsOneWidget);
    handle.dispose();
    await close(tester);
  });

  testWidgets('smart mode fits a 320 px phone', (tester) async {
    final fake = FakeDuctbridge();
    final info = ((fake.system['aircons'] as Map)['ac1'] as Map)['info'] as Map;
    info['mode'] = 'myauto';
    info['myAutoModeEnabled'] = true;
    await launch(tester, fake: fake, size: const Size(320, 640));
    expect(find.text('Cool above'), findsOneWidget);
    expect(tester.takeException(), isNull);
    await close(tester);
  });

  for (final size in const [Size(320, 640), Size(1280, 800), Size(800, 1280)]) {
    testWidgets('lays out without overflow at $size', (tester) async {
      await launch(tester, size: size);
      expect(tester.takeException(), isNull);
      await tester.scrollUntilVisible(
        find.text('Zone 4'),
        200,
        scrollable: find.byType(Scrollable).last,
      );
      expect(tester.takeException(), isNull);
      await close(tester);
    });
  }
}
