/// Changes the user made that ductbridge does not report yet.
///
/// ductbridge only reports a change once the control box has applied it,
/// which takes a few seconds. Until then the app shows what the user asked
/// for, so a control does not jump back. Each change is held until a poll
/// shows it, or until [ttl] passes, after which the app shows what the box
/// reports again.
///
/// Paths are dotted, relative to the `ac1` aircon: `info.setTemp`,
/// `zones.z01.value`.
class PendingChanges {
  PendingChanges({this.ttl = const Duration(seconds: 25)});

  final Duration ttl;
  final Map<String, ({Object value, DateTime expires})> _entries = {};

  bool get isEmpty => _entries.isEmpty;

  Iterable<String> get paths => _entries.keys;

  void put(String path, Object value, DateTime now) {
    _entries[path] = (value: value, expires: now.add(ttl));
  }

  void removeAll(Iterable<String> paths) {
    for (final p in paths.toList()) {
      _entries.remove(p);
    }
  }

  /// The changes as a nested patch, shaped like a `setAircon` body.
  Map<String, Object?> patch() =>
      nest({for (final e in _entries.entries) e.key: e.value.value});

  /// Drops every change [ac1] (the server's raw `ac1` object) now shows.
  /// Returns the paths that expired without being shown.
  List<String> reconcile(Map<String, Object?> ac1, DateTime now) {
    final expired = <String>[];
    _entries.removeWhere((path, e) {
      if (sameValue(lookup(ac1, path), e.value)) return true;
      if (!now.isBefore(e.expires)) {
        expired.add(path);
        return true;
      }
      return false;
    });
    return expired;
  }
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
