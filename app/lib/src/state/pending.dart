/// Changes the user made that ductbridge does not report yet.
///
/// ductbridge only reports a change once the control box has applied it,
/// which takes a few seconds. Until then the app shows what the user asked
/// for, so a control does not jump back.
///
/// Each change gets a generation when it is made. A change only counts as
/// shown once its own request was acknowledged ([acked]) and a poll that
/// *started after* that acknowledgement reports the value; an earlier poll
/// says nothing about it. If no such poll shows it within [ttl] of the
/// acknowledgement, the app shows what the box reports again. A failed
/// request rolls back only the changes it carried ([rollBack]), never a
/// newer choice for the same field.
///
/// Paths are dotted, relative to the `ac1` aircon: `info.setTemp`,
/// `zones.z01.value`.
class PendingChanges {
  PendingChanges({this.ttl = const Duration(seconds: 25)});

  final Duration ttl;
  final Map<String, _Entry> _entries = {};
  int _clock = 0;

  bool get isEmpty => _entries.isEmpty;

  Iterable<String> get paths => _entries.keys;

  /// Records a change; returns its generation.
  int put(String path, Object value) {
    final gen = ++_clock;
    _entries[path] = _Entry(value, gen);
    return gen;
  }

  /// A mark to take when a poll starts, for [reconcile].
  int mark() => ++_clock;

  /// The request carrying [gens] (path → generation) was acknowledged.
  void acked(Map<String, int> gens, DateTime now) {
    final at = ++_clock;
    gens.forEach((path, gen) {
      final e = _entries[path];
      if (e != null && e.gen == gen) {
        e.ackedAt = at;
        e.expires = now.add(ttl);
      }
    });
  }

  /// The request carrying [gens] failed: drops those changes, unless the
  /// user has changed the field again since.
  void rollBack(Map<String, int> gens) {
    gens.forEach((path, gen) {
      if (_entries[path]?.gen == gen) _entries.remove(path);
    });
  }

  /// A scene ran after every change made before [mark]: those changes are
  /// superseded (the scene may have set the same fields), so stop showing
  /// them. Changes made since [mark] stay.
  void dropBefore(int mark) => _entries.removeWhere((_, e) => e.gen < mark);

  /// The changes as a nested patch, shaped like a `setAircon` body.
  Map<String, Object?> patch() =>
      nest({for (final e in _entries.entries) e.key: e.value.value});

  /// Drops every acknowledged change that [ac1] (the server's raw `ac1`
  /// object, from a poll started at [pollMark]) shows. Returns the paths
  /// that expired without being shown.
  List<String> reconcile(
    Map<String, Object?> ac1, {
    required int pollMark,
    required DateTime now,
  }) {
    final expired = <String>[];
    _entries.removeWhere((path, e) {
      final ackedAt = e.ackedAt;
      if (ackedAt == null) return false;
      if (pollMark > ackedAt && sameValue(lookup(ac1, path), e.value)) {
        return true;
      }
      if (!now.isBefore(e.expires!)) {
        expired.add(path);
        return true;
      }
      return false;
    });
    return expired;
  }
}

class _Entry {
  _Entry(this.value, this.gen);

  final Object value;
  final int gen;
  int? ackedAt;
  DateTime? expires;
}

/// `{"info.setTemp": 22}` → `{"info": {"setTemp": 22}}`.
Map<String, Object?> nest(Map<String, Object?> flat) {
  final out = <String, Object?>{};
  for (final e in flat.entries) {
    final parts = e.key.split('.');
    var node = out;
    for (final p in parts.take(parts.length - 1)) {
      node = (node[p] ??= <String, Object?>{}) as Map<String, Object?>;
    }
    node[parts.last] = e.value;
  }
  return out;
}

Object? lookup(Map<String, Object?> root, String path) {
  Object? node = root;
  for (final p in path.split('.')) {
    if (node is! Map) return null;
    node = node[p];
  }
  return node;
}

/// Equality as JSON sees it: 24 and 24.0 are the same.
bool sameValue(Object? a, Object? b) {
  if (a is num && b is num) return a.toDouble() == b.toDouble();
  return a == b;
}
