import 'dart:io';

/// The port ductbridge serves its tablet API on.
const int defaultPort = 2025;

/// Where a ductbridge lives, and how to reach it.
///
/// v1 talks plain HTTP to ductbridge's tablet API on the local network
/// (or over a VPN into it). That API has no login and no encryption, so
/// [Endpoint] only accepts hosts that are on a private network; remote
/// access through Cloudflare Access (HTTPS plus service-token headers) is
/// planned for v2 and will add a second kind of endpoint here.
class Endpoint {
  const Endpoint({required this.host, this.port = defaultPort});

  final String host;
  final int port;

  /// The base URI requests are built on.
  Uri get baseUri => Uri(scheme: 'http', host: host, port: port);

  /// Headers sent with every request. Empty for direct access; v2 adds the
  /// Cloudflare Access service-token headers here.
  Map<String, String> get headers => const {};

  /// "host" or "host:port" as the user would type it back.
  String get label {
    final h = host.contains(':') ? '[$host]' : host;
    return port == defaultPort ? h : '$h:$port';
  }

  Map<String, Object> toJson() => {'host': host, 'port': port};

  static Endpoint? fromJson(Object? json) {
    if (json is! Map) return null;
    final host = json['host'];
    final port = json['port'];
    if (host is! String || port is! int) return null;
    // Through the label, so an IPv6 host keeps its brackets and its port.
    return parseAddress(Endpoint(host: host, port: port).label).endpoint;
  }

  @override
  bool operator ==(Object other) =>
      other is Endpoint && other.host == host && other.port == port;

  @override
  int get hashCode => Object.hash(host, port);
}

/// The result of reading what the user typed into the address field.
class ParsedAddress {
  const ParsedAddress.ok(Endpoint this.endpoint) : error = null;
  const ParsedAddress.error(String this.error) : endpoint = null;

  final Endpoint? endpoint;
  final String? error;
}

final _hostLabel = RegExp(r'^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$');

/// Parses "192.168.1.20", "192.168.1.20:2025", "ductbridge.local",
/// "[fe80::1]:2025" and the same with a leading "http://". Anything with a
/// path, user info or another scheme is refused.
ParsedAddress parseAddress(String input) {
  var s = input.trim();
  if (s.isEmpty) return const ParsedAddress.error('Enter an address');
  final lower = s.toLowerCase();
  if (lower.startsWith('http://')) {
    s = s.substring(7);
  } else if (lower.contains('://')) {
    return const ParsedAddress.error('Use just the address, e.g. 192.168.1.20');
  }
  if (s.endsWith('/')) s = s.substring(0, s.length - 1);
  if (s.contains('/') || s.contains('@') || s.contains('?')) {
    return const ParsedAddress.error('Use just the address, e.g. 192.168.1.20');
  }

  String host;
  var port = defaultPort;
  if (s.startsWith('[')) {
    final end = s.indexOf(']');
    if (end < 0) return const ParsedAddress.error('Missing "]"');
    host = s.substring(1, end);
    final rest = s.substring(end + 1);
    if (rest.isNotEmpty) {
      if (!rest.startsWith(':')) {
        return const ParsedAddress.error('Not a valid address');
      }
      final p = _port(rest.substring(1));
      if (p == null) return const ParsedAddress.error('Port must be 1–65535');
      port = p;
    }
    if (InternetAddress.tryParse(host)?.type != InternetAddressType.IPv6) {
      return const ParsedAddress.error('Not a valid IPv6 address');
    }
  } else if (':'.allMatches(s).length > 1) {
    // A bare IPv6 address, without a port.
    if (InternetAddress.tryParse(s)?.type != InternetAddressType.IPv6) {
      return const ParsedAddress.error('Not a valid address');
    }
    host = s;
  } else {
    final colon = s.indexOf(':');
    host = colon < 0 ? s : s.substring(0, colon);
    if (colon >= 0) {
      final p = _port(s.substring(colon + 1));
      if (p == null) return const ParsedAddress.error('Port must be 1–65535');
      port = p;
    }
    host = host.toLowerCase();
    if (host.endsWith('.')) host = host.substring(0, host.length - 1);
    final ip = InternetAddress.tryParse(host);
    if (ip == null) {
      if (host.length > 253 || !host.split('.').every(_hostLabel.hasMatch)) {
        return const ParsedAddress.error('Not a valid host name');
      }
      if (RegExp(r'^[0-9.]+$').hasMatch(host)) {
        return const ParsedAddress.error('Not a valid IPv4 address');
      }
    }
  }
  return ParsedAddress.ok(Endpoint(host: host, port: port));
}

int? _port(String s) {
  if (!RegExp(r'^[0-9]{1,5}$').hasMatch(s)) return null;
  final p = int.parse(s);
  return p >= 1 && p <= 65535 ? p : null;
}

/// Whether [a] is on a private, link-local, loopback or carrier-grade NAT
/// (VPN overlays such as Tailscale) network, i.e. not routed on the
/// internet.
bool isPrivateAddress(InternetAddress a) {
  if (a.isLoopback || a.isLinkLocal) return true;
  final b = a.rawAddress;
  if (a.type == InternetAddressType.IPv4) {
    return b[0] == 10 ||
        (b[0] == 172 && b[1] >= 16 && b[1] <= 31) ||
        (b[0] == 192 && b[1] == 168) ||
        (b[0] == 100 && b[1] >= 64 && b[1] <= 127);
  }
  if (a.type == InternetAddressType.IPv6) {
    // Unique local fc00::/7, or an IPv4-mapped private address.
    if ((b[0] & 0xfe) == 0xfc) return true;
    final mapped =
        b.sublist(0, 10).every((x) => x == 0) && b[10] == 0xff && b[11] == 0xff;
    if (mapped) {
      return isPrivateAddress(InternetAddress.fromRawAddress(b.sublist(12)));
    }
  }
  return false;
}

/// Resolves a host name to addresses. Injected so tests need no DNS.
typedef Resolver = Future<List<InternetAddress>> Function(String host);

Future<List<InternetAddress>> systemResolver(String host) =>
    InternetAddress.lookup(host);

const String _publicError =
    'That address is on the internet. Direct control only works on your '
    'home network or over a VPN, because the connection is not encrypted.';

/// Resolves [e]'s host and checks that it is on a private network, before
/// the app sends it plain HTTP. Returns the address to connect to, or an
/// error message.
///
/// Host names are resolved and every address must be private, so a name
/// that points at a public address is refused like the address itself.
/// The client connects to the returned address, not the name, so the name
/// cannot change to a public address between the check and the request.
Future<({InternetAddress? address, String? error})> resolvePrivate(
  Endpoint e, {
  Resolver resolve = systemResolver,
}) async {
  final ip = InternetAddress.tryParse(e.host);
  if (ip != null) {
    return isPrivateAddress(ip)
        ? (address: ip, error: null)
        : (address: null, error: _publicError);
  }
  final notFound = 'Could not find "${e.host}" on this network';
  List<InternetAddress> addrs;
  try {
    addrs = await resolve(e.host).timeout(const Duration(seconds: 5));
  } on Object {
    return (address: null, error: notFound);
  }
  if (addrs.isEmpty) return (address: null, error: notFound);
  if (!addrs.every(isPrivateAddress)) {
    return (address: null, error: _publicError);
  }
  // Prefer IPv4: link-local IPv6 would need a scope id.
  final v4 = addrs.where((a) => a.type == InternetAddressType.IPv4);
  return (address: v4.isNotEmpty ? v4.first : addrs.first, error: null);
}

/// [resolvePrivate]'s error message, or null when [e] is fine.
Future<String?> checkPrivate(
  Endpoint e, {
  Resolver resolve = systemResolver,
}) async => (await resolvePrivate(e, resolve: resolve)).error;
