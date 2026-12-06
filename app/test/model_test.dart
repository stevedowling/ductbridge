import 'package:ductbridge_app/src/model/system.dart';
import 'package:flutter_test/flutter_test.dart';

import 'fake_ductbridge.dart';

void main() {
  test('parses the simulator reply', () {
    final d = SystemData.tryParse(fixture())!;
    final info = d.aircon.info;
    expect(d.name, 'ductbridge');
    expect(info.name, 'Aircon');
    expect(info.on, isFalse);
    expect(info.mode, Mode.cool);
    expect(info.fan, Fan.medium);
    expect(info.setTemp, 24);
    expect(info.freshAir, isFalse);
    expect(info.climateControl, isFalse);
    expect(info.myAuto, isFalse);
    expect(info.quietNight, isFalse);
    expect(info.smartFanEnabled, isFalse);
    expect(info.filterClean, isFalse);
    expect(info.errorCode, isEmpty);
    expect(d.aircon.zones.map((z) => z.key), ['z01', 'z02', 'z03', 'z04']);
    final z1 = d.aircon.zones.first;
    expect(z1.hasSensor, isTrue);
    expect(z1.measuredTemp, 25.4);
    expect(z1.setTemp, 23);
    final z3 = d.aircon.zone(3)!;
    expect(z3.hasSensor, isFalse);
    expect(z3.percent, 60);
    expect(d.aircon.zone(4)!.open, isFalse);
  });

  test('features left out by ductbridge are null', () {
    final j = fixture();
    final info = ((j['aircons'] as Map)['ac1'] as Map)['info'] as Map;
    info
      ..remove('quietNightModeEnabled')
      ..remove('myAutoModeEnabled')
      ..['freshAirStatus'] = 'none';
    final i = SystemData.tryParse(j)!.aircon.info;
    expect(i.quietNight, isNull);
    expect(i.myAuto, isNull);
    expect(i.freshAir, isNull);
  });

  test('not ductbridge', () {
    expect(SystemData.tryParse(null), isNull);
    expect(SystemData.tryParse({'aircons': {}}), isNull);
    expect(SystemData.tryParse([1]), isNull);
  });

  test('tolerates bad zone keys and types', () {
    final j = fixture();
    final zones = ((j['aircons'] as Map)['ac1'] as Map)['zones'] as Map;
    zones['z1'] = {'name': 'alias'};
    zones['z11'] = {};
    (zones['z02'] as Map)['value'] = 'x';
    final d = SystemData.tryParse(j)!;
    expect(d.aircon.zones.length, 4);
    expect(d.aircon.zone(2)!.percent, 0);
  });

  test('withAirconPatch overlays without changing the original', () {
    final d = SystemData.tryParse(fixture())!;
    final p = d.withAirconPatch({
      'info': {'state': 'on', 'setTemp': 21.5},
      'zones': {
        'z03': {'value': 80},
      },
    });
    expect(p.aircon.info.on, isTrue);
    expect(p.aircon.info.setTemp, 21.5);
    expect(p.aircon.zone(3)!.percent, 80);
    expect(d.aircon.info.on, isFalse);
    expect(d.aircon.zone(3)!.percent, 60);
  });

  test(
    'scenes: custom in order, built-ins only with aircon settings, undo last',
    () {
      final j = fixture();
      final my = j['myScenes'] as Map<String, Object?>;
      final scenes = my['scenes'] as Map<String, Object?>;
      scenes['sa'] = {'id': 'sa', 'name': 'Evening'};
      scenes['sb'] = {'id': 'sb', 'name': 'Morning'};
      scenes['s0'] = {'id': 's0', 'name': 'MyUndo'};
      (scenes['s2'] as Map)['aircons'] = {
        'ac1': {
          'info': {'state': 'off'},
        },
      };
      my['scenesOrder'] = ['sb', 'sa', 's1', 'sb', 'missing'];
      final s = SystemData.tryParse(j)!.scenes;
      expect(s.map((x) => x.id), ['sb', 'sa', 's2', 's0']);
      expect(s.last.isUndo, isTrue);
    },
  );

  test('effective mode under smart auto', () {
    final j = fixture();
    final info = ((j['aircons'] as Map)['ac1'] as Map)['info'] as Map;
    info['mode'] = 'myauto';
    info['myAutoModeCurrentSetMode'] = 'heat';
    final i = SystemData.tryParse(j)!.aircon.info;
    expect(i.mode, Mode.myAuto);
    expect(i.effectiveMode, Mode.heat);
  });

  test('events: order, fields, other triggers, last fired', () {
    final j = fixture();
    j['myMonitors'] = {
      'monitors': {
        'm1': {
          'id': 'm1',
          'name': 'Hot',
          'monitorEnabled': true,
          'activeDays': 62,
          'startTime': 720,
          'endTime': 1080,
          'events': {
            'zoneTempEnabled': true,
            'zoneTempThresholdValue': 26.5,
            'zoneTempBelowThresholdSelected': false,
            'motionEnabled': true,
            'lastTriggeredTimestamp': 1700000000,
          },
          'actions': {
            'airconsEnabled': true,
            'lightsEnabled': true,
            'aircons': {
              'ac1': {
                'info': {'state': 'on', 'mode': 'cool'},
              },
            },
          },
        },
        'm2': {'id': 'm2', 'name': 'Cold'},
        'm3': 'not an object',
      },
      'monitorsOrder': ['m2', 'm1', 'm2'],
    };
    final d = SystemData.tryParse(j)!;
    expect(d.monitors.map((m) => m.id), ['m2', 'm1']);
    final m = d.monitor('m1')!;
    expect(m.enabled, isTrue);
    expect(m.activeDays, 62);
    expect((m.startTime, m.endTime, m.allDay), (720, 1080, false));
    expect((m.zoneTemp, m.threshold, m.below), (true, 26.5, false));
    expect(m.airconAction, isTrue);
    expect(m.action, {'state': 'on', 'mode': 'cool'});
    expect(m.otherTriggers, ['motion', 'lights']);
    expect(
      m.lastTriggered,
      DateTime.fromMillisecondsSinceEpoch(1700000000 * 1000),
    );
    final cold = d.monitor('m2')!;
    expect(
      (cold.enabled, cold.allDay, cold.lastTriggered),
      (false, true, null),
    );
  });

  test('editable scenes: custom in order, then every built-in, no undo', () {
    final j = fixture();
    final my = j['myScenes'] as Map<String, Object?>;
    final scenes = my['scenes'] as Map<String, Object?>;
    scenes['s0'] = {'id': 's0', 'name': 'MyUndo'};
    scenes['sa'] = {
      'id': 'sa',
      'name': 'Morning',
      'timerEnabled': true,
      'startTime': 390,
      'activeDays': 62,
      'aircons': {
        'ac1': {
          'info': {'state': 'on'},
        },
      },
    };
    my['scenesOrder'] = ['sa'];
    final d = SystemData.tryParse(j)!;
    expect(d.editableScenes.map((s) => s.id), ['sa', 's1', 's2', 's3', 's4']);
    // The run chips still hide built-ins that do nothing.
    expect(d.scenes.map((s) => s.id), ['sa', 's0']);
    final sa = d.editableScenes.first;
    expect((sa.timerEnabled, sa.startTime, sa.activeDays), (true, 390, 62));
    expect(sa.aircon['info'], {'state': 'on'});
  });
}
