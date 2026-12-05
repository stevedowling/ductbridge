import 'dart:io';

/// The port ductbridge serves its tablet API on.
const int defaultPort = 2025;

/// Where a ductbridge lives, and how to reach it.
sealed class Endpoint {
  const Endpoint();

  /// The base URI requests are built on.
  Uri get baseUri;

  /// Headers sent with every request.
  Map<String, String> get headers;

  /// Short form for the user, e.g. "192.168.1.20" or "aircon.example.com".
  String get label;
}

/// ductbridge on the local network (or over a VPN into it), reached
/// directly over plain HTTP.
///
/// ductbridge's tablet API has no login and no encryption, so the client
/// only talks to a [LocalEndpoint] that resolves to a private address
/// ([resolvePrivate]); for access from anywhere, see [AccessEndpoint].
final class LocalEndpoint extends Endpoint {
  const LocalEndpoint({required this.host, this.port = defaultPort});

  final String host;
  final int port;

  @override
  Uri get baseUri => Uri(scheme: 'http', host: host, port: port);

  @override
  Map<String, String> get headers => const {};

  /// "host" or "host:port" as the user would type it back.
  @override
  String get label {
    final h = host.contains(':') ? '[$host]' : host;
    return port == defaultPort ? h : '$h:$port';
  }

  Map<String, Object> toJson() => {'host': host, 'port': port};

  static LocalEndpoint? fromJson(Object? json) {
    if (json is! Map) return null;
    final host = json['host'];
    final port = json['port'];
    if (host is! String || port is! int) return null;
    // Through the label, so an IPv6 host keeps its brackets and its port.
    return parseAddress(LocalEndpoint(host: host, port: port).label).endpoint;
  }

  @override
  bool operator ==(Object other) =>
      other is LocalEndpoint && other.host == host && other.port == port;

  @override
  int get hashCode => Object.hash(host, port);
}

/// ductbridge published through a Cloudflare Tunnel and protected by
/// Cloudflare Access, reached over HTTPS with a service token.
///
/// Every request carries the token in the `CF-Access-Client-Id` and
/// `CF-Access-Client-Secret` headers (Cloudflare's service-token docs). The
/// Access policy must use the Service Auth action. Only HTTPS origins are
/// accepted, and the client never follows redirects, so the token only
/// ever goes to [origin].
final class AccessEndpoint extends Endpoint {
  AccessEndpoint({
    required this.origin,
    required this.clientId,
    required this.clientSecret,
  }) : assert(origin.scheme == 'https');

  /// `https://host[:port]`, no path.
  final Uri origin;
  final String clientId;
  final String clientSecret;

  @override
  Uri get baseUri => origin;

  @override
  Map<String, String> get headers => {
    'CF-Access-Client-Id': clientId,
    'CF-Access-Client-Secret': clientSecret,
  };

  @override
  String get label =>
      origin.hasPort ? '${origin.host}:${origin.port}' : origin.host;

  @override
  bool operator ==(Object other) =>
      other is AccessEndpoint &&
      other.origin == origin &&
      other.clientId == clientId &&
      other.clientSecret == clientSecret;

  @override
  int get hashCode => Object.hash(origin, clientId, clientSecret);
}

/// Reads the remote-access form. Returns the endpoint or an error per
/// field (`url`, `id`, `secret`).
({AccessEndpoint? endpoint, Map<String, String> errors}) parseAccess({
  required String url,
  required String clientId,
  required String clientSecret,
}) {
  final errors = <String, String>{};
  Uri? origin;
  var u = url.trim();
  if (u.isEmpty) {
    errors['url'] = 'Enter the address Cloudflare publishes ductbridge on';
  } else {
    if (!u.contains('://')) u = 'https://$u';
    final parsed = Uri.tryParse(u);
    if (parsed == null || parsed.host.isEmpty) {
      errors['url'] = 'Not a valid address';
    } else if (parsed.scheme != 'https') {
      errors['url'] =
          'Must be https:// (the token must never travel unencrypted)';
    } else if (parsed.userInfo.isNotEmpty ||
        parsed.hasQuery ||
        parsed.hasFragment ||
        (parsed.path.isNotEmpty && parsed.path != '/')) {
      errors['url'] = 'Use just the address, e.g. https://aircon.example.com';
    } else if (InternetAddress.tryParse(parsed.host) case final ip?
        when isPrivateAddress(ip)) {
      errors['url'] =
          'That is a home-network address; use it as the home address';
    } else {
      origin = Uri(
        scheme: 'https',
        host: parsed.host.toLowerCase(),
        port: parsed.hasPort && parsed.port != 443 ? parsed.port : null,
      );
    }
  }
  final id = cleanToken(clientId, 'CF-Access-Client-Id');
  final secret = cleanToken(clientSecret, 'CF-Access-Client-Secret');
  if (id.isEmpty) {
    errors['id'] = 'Enter the service token\'s Client ID';
  } else if (!_tokenChars.hasMatch(id)) {
    errors['id'] = 'Unexpected characters; paste the Client ID as shown';
  }
  if (secret.isEmpty) {
    errors['secret'] = 'Enter the service token\'s Client Secret';
  } else if (!_tokenChars.hasMatch(secret)) {
    errors['secret'] =
        'Unexpected characters; paste the Client Secret as shown';
  }
  if (errors.isNotEmpty || origin == null) {
    return (endpoint: null, errors: errors);
  }
  return (
    endpoint: AccessEndpoint(
      origin: origin,
      clientId: id,
      clientSecret: secret,
    ),
    errors: errors,
  );
}

/// Header values: visible ASCII only, so nothing can break out of a header.
final _tokenChars = RegExp(r'^[\x21-\x7e]{1,256}$');

/// Trims a pasted token, and a leading "Header-Name:" if it was pasted
/// along (Cloudflare shows the token as ready-made header lines).
String cleanToken(String s, String header) {
  var t = s.trim();
  if (t.toLowerCase().startsWith('${header.toLowerCase()}:')) {
    t = t.substring(header.length + 1).trim();
  }
  return t;
}

/// The result of reading what the user typed into the address field.
class ParsedAddress {
  const ParsedAddress.ok(LocalEndpoint this.endpoint) : error = null;
  const ParsedAddress.error(String this.error) : endpoint = null;

  final LocalEndpoint? endpoint;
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
  return ParsedAddress.ok(LocalEndpoint(host: host, port: port));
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
  LocalEndpoint e, {
  Resolver resolve = systemResolver,
  Duration timeout = const Duration(seconds: 5),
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
    addrs = await resolve(e.host).timeout(timeout);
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
  LocalEndpoint e, {
  Resolver resolve = systemResolver,
}) async => (await resolvePrivate(e, resolve: resolve)).error;
