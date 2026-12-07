import 'dart:async';

import 'package:flutter/foundation.dart';

import '../api/client.dart';
import '../model/system.dart';
import 'pending.dart';

/// How the connection to ductbridge is doing.
enum LinkState {
  /// No reply yet since starting.
  connecting,

  /// The last poll succeeded.
  ok,

  /// ductbridge answered 503: discovering the system or unit offline.
  notReady,

  /// The last poll failed.
  unreachable,
}

/// Polls ductbridge and sends the user's changes.
///
/// [data] is what ductbridge last reported with the user's pending changes
/// laid over it (see [PendingChanges]). Changes from controls that are
/// dragged or tapped repeatedly (setpoints, damper percent) are debounced
/// and sent as one request; requests go out one at a time, in order.
class AirconController extends ChangeNotifier {
  AirconController(
    this.client, {
    this.pollInterval = const Duration(seconds: 4),
    this.debounce = const Duration(milliseconds: 700),
    DateTime Function()? clock,
  }) : _now = clock ?? DateTime.now;

  final AirconApi client;
  final Duration pollInterval;
  final Duration debounce;
  final DateTime Function() _now;

  final PendingChanges _pending = PendingChanges();

  /// Changes not sent yet: path → value and its pending generation.
  final Map<String, ({Object value, int gen})> _outbox = {};
  final StreamController<String> _messages = StreamController.broadcast();

  SystemData? _server;
  SystemData? _view;
  LinkState _link = LinkState.connecting;
  String? _linkMessage;
  DateTime? _lastOk;
  Timer? _pollTimer;
  Timer? _debounceTimer;
  Future<void> _sending = Future.value();
  bool _polling = false;
  bool _disposed = false;
  Capabilities _capabilities = Capabilities.unknown;

  /// What to show: the last report with pending changes applied.
  SystemData? get data => _view;

  /// What the system offers beyond [data]; fetched once each time
  /// ductbridge is reached after not being reachable (start, reconnect).
  Capabilities get capabilities => _capabilities;
  LinkState get link => _link;

  /// How ductbridge was last reached (home or through Cloudflare).
  Via? get via => client.via;

  /// Why the link is not [LinkState.ok], in words.
  String? get linkMessage => _linkMessage;
  DateTime? get lastOk => _lastOk;

  /// Whether controls can be used: there is data and ductbridge is up.
  bool get canControl => _view != null && _link == LinkState.ok;

  /// One-off messages for the user (refusals, failures).
  Stream<String> get messages => _messages.stream;

  /// Starts polling (now, then every [pollInterval]).
  void start() {
    if (_pollTimer != null || _disposed) return;
    unawaited(refresh());
    _pollTimer = Timer.periodic(pollInterval, (_) => unawaited(refresh()));
  }

  /// Stops polling, e.g. while the app is in the background.
  void pause() {
    _pollTimer?.cancel();
    _pollTimer = null;
  }

  Future<void> refresh() async {
    if (_polling || _disposed) return;
    _polling = true;
    final mark = _pending.mark();
    try {
      final d = await client.fetchSystem();
      if (_disposed) return;
      _server = d;
      if (_link != LinkState.ok) unawaited(_loadCapabilities());
      _link = LinkState.ok;
      _linkMessage = null;
      _lastOk = _now();
      final ac1 =
          (d.raw['aircons'] as Map<String, Object?>)['ac1']
              as Map<String, Object?>;
      final expired = _pending.reconcile(ac1, pollMark: mark, now: _now());
      if (expired.isNotEmpty) {
        _say('The aircon has not confirmed the change yet');
      }
      _rebuild();
    } on NotReadyException catch (e) {
      _setLink(LinkState.notReady, e.message);
    } on ApiException catch (e) {
      _setLink(LinkState.unreachable, e.message);
    } finally {
      _polling = false;
    }
  }

  Future<void> _loadCapabilities() async {
    try {
      final c = Capabilities.parse(
        await client.ductbridgeGet('/ductbridge/capabilities'),
      );
      if (_disposed) return;
      _capabilities = c;
      notifyListeners();
    } on ApiException {
      // An older ductbridge, or a passing failure: keep what we have; the
      // next reconnect asks again.
    }
  }

  // Commands. Each is a no-op without data.

  void setPower(bool on) => _change({'info.state': on ? 'on' : 'off'});

  void setMode(Mode m) => _change({'info.mode': m.wire});

  void setFan(Fan f) => _change({'info.fan': f.wire});

  void setSetTemp(double t) =>
      _change({'info.setTemp': clampTemp(t)}, debounced: true);

  void setMyZone(int zone) => _change({'info.myZone': zone});

  void setFreshAir(bool on) =>
      _change({'info.freshAirStatus': on ? 'on' : 'off'});

  void setZoneOpen(Zone z, bool open) =>
      _change({'zones.${z.key}.state': open ? 'open' : 'close'});

  void setZonePercent(Zone z, int percent) => _change({
    'zones.${z.key}.value': (percent ~/ 5 * 5).clamp(5, 100),
  }, debounced: true);

  void setZoneTemp(Zone z, double t) =>
      _change({'zones.${z.key}.setTemp': clampTemp(t)}, debounced: true);

  void renameZone(Zone z, String name) =>
      _change({'zones.${z.key}.name': name.trim()});

  void renameAircon(String name) => _change({'info.name': name.trim()});

  /// Minutes until the unit turns on (or off); 0 cancels.
  void setTimer({required bool turnOn, required int minutes}) => _change({
    turnOn ? 'info.countDownToOn' : 'info.countDownToOff': minutes.clamp(
      0,
      720,
    ),
  });

  void setClimateControl(bool on) =>
      _change({'info.climateControlModeEnabled': on});

  void setQuietNight(bool on) => _change({'info.quietNightModeEnabled': on});

  /// Settings → Auto mode: room sensors (MyAuto, the official app's
  /// MyAuto option) or the unit's own auto. Running in Auto now switches
  /// to the chosen kind at once.
  void setAutoModeRooms(bool rooms) {
    final mode = data?.aircon.info.mode;
    _change({
      'info.myAutoModeEnabled': rooms,
      if (mode == Mode.auto || mode == Mode.myAuto)
        'info.mode': rooms ? Mode.myAuto.wire : Mode.auto.wire,
    });
  }

  /// Settings → Auto fan: room sensors (MyFan, the official app's MyFan
  /// option) or the unit's own auto fan. A fan on Auto now switches to the
  /// chosen kind at once.
  void setAutoFanRooms(bool rooms) {
    final fan = data?.aircon.info.fan;
    _change({
      'info.aaAutoFanModeEnabled': rooms,
      if (fan == Fan.auto || fan == Fan.smart)
        'info.fan': rooms ? Fan.smart.wire : Fan.auto.wire,
    });
  }

  void setMyAutoTargets({required double cool, required double heat}) =>
      _change({
        'info.myAutoCoolTargetTemp': cool,
        'info.myAutoHeatTargetTemp': heat,
      }, debounced: true);

  /// Filter reset. Not shown optimistically: ductbridge reports the flag
  /// cleared once the control box has.
  Future<void> resetFilter() => !_ready()
      ? Future.value()
      : _sendNow(() async {
          await client.setAircon({
            'info': {'filterCleanStatus': 0},
          });
          _say('Filter reset sent');
        });

  Future<void> runScene(Scene s) {
    if (!_ready()) return Future.value();
    // Edits still debouncing go first, so they cannot undo the scene.
    _flush();
    final mark = _pending.mark();
    return _sendNow(() async {
      await client.runScene(s.id);
      // The scene supersedes what the user changed before it.
      _pending.dropBefore(mark);
      _rebuild();
      _say(s.isUndo ? 'Undone' : '${s.name} started');
    });
  }

  /// Adds or updates an event; true once ductbridge has accepted it.
  Future<bool> saveMonitor(Map<String, Object?> monitor, {String? done}) =>
      _save(() => client.setMonitor(monitor), done);

  Future<bool> deleteMonitor(Monitor m) =>
      saveMonitor({'id': m.id, 'name': ''}, done: '${m.name} deleted');

  Future<bool> setMonitorEnabled(Monitor m, bool on) =>
      saveMonitor({'id': m.id, 'monitorEnabled': on});

  /// Adds or updates a scene; true once ductbridge has accepted it.
  Future<bool> saveScene(Map<String, Object?> scene, {String? done}) =>
      _save(() => client.setScene(scene), done);

  /// Renames the system (`setAircon` `system.name`); names as ductbridge allows
  /// (1–32 characters).
  Future<bool> renameSystem(String name) =>
      _save(() => client.setSystemName(name.trim()), 'System renamed');

  /// Deletes a custom scene, or clears a built-in's aircon settings (it
  /// then does nothing, its default).
  Future<bool> deleteScene(Scene s) => s.builtIn
      ? saveScene({
          'id': s.id,
          'aircons': <String, Object?>{},
        }, done: '${s.name} cleared')
      : saveScene({'id': s.id, 'name': ''}, done: '${s.name} deleted');

  /// A new id for a scene ("s…") or event ("m…"): letters and digits, as
  /// ductbridge wants, unlikely to clash with one made elsewhere.
  String newId(String prefix) =>
      prefix + _now().microsecondsSinceEpoch.toRadixString(36);

  /// Scene and event saves change only ductbridge's own state, so the
  /// result is there at once: poll straight away.
  Future<bool> _save(Future<void> Function() send, String? done) {
    if (!_ready()) return Future.value(false);
    var ok = false;
    return _sendNow(() async {
      await send();
      ok = true;
      if (done != null) _say(done);
      await refresh();
    }).then((_) => ok);
  }

  static double clampTemp(double t) =>
      ((t * 2).round() / 2).clamp(minSetTemp, maxSetTemp);

  // Internals.

  /// Whether a change can be sent now; says why not otherwise. While
  /// ductbridge is unreachable the screen stays scrollable, so controls
  /// still respond and land here.
  bool _ready() {
    if (canControl) return true;
    if (_view != null) {
      _say(
        _link == LinkState.notReady
            ? 'ductbridge is not ready yet'
            : 'Not connected to ductbridge',
      );
    }
    return false;
  }

  void _change(Map<String, Object> fields, {bool debounced = false}) {
    if (!_ready()) return;
    fields.forEach((p, v) => _outbox[p] = (value: v, gen: _pending.put(p, v)));
    _rebuild();
    _debounceTimer?.cancel();
    if (debounced) {
      _debounceTimer = Timer(debounce, _flush);
    } else {
      _flush();
    }
  }

  void _flush() {
    _debounceTimer?.cancel();
    _debounceTimer = null;
    if (_outbox.isEmpty) return;
    final body = nest({for (final e in _outbox.entries) e.key: e.value.value});
    final gens = {for (final e in _outbox.entries) e.key: e.value.gen};
    _outbox.clear();
    unawaited(
      _sendNow(
        () => client.setAircon(body),
        onSent: () => _pending.acked(gens, _now()),
        onError: () {
          _pending.rollBack(gens);
          _rebuild();
        },
      ),
    );
  }

  /// Sends after any earlier request, then polls soon to pick up the
  /// result.
  Future<void> _sendNow(
    Future<void> Function() send, {
    VoidCallback? onSent,
    VoidCallback? onError,
  }) {
    final next = _sending.then((_) async {
      if (_disposed) return;
      try {
        await send();
        onSent?.call();
        Timer(const Duration(milliseconds: 1200), () => unawaited(refresh()));
      } on RefusedException catch (e) {
        onError?.call();
        _say('Not changed: ${e.message}');
      } on ApiException catch (e) {
        onError?.call();
        _say('Not changed: ${e.message}');
      }
    });
    _sending = next;
    return next;
  }

  void _setLink(LinkState s, String message) {
    if (_disposed) return;
    _link = s;
    _linkMessage = message;
    _notify();
  }

  void _rebuild() {
    final s = _server;
    _view = s?.withAirconPatch(_pending.patch());
    _notify();
  }

  void _say(String m) {
    if (!_disposed) _messages.add(m);
  }

  void _notify() {
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    pause();
    _debounceTimer?.cancel();
    unawaited(_messages.close());
    client.close();
    super.dispose();
  }
}
