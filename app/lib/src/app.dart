import 'package:material_ui/material_ui.dart';

import 'api/client.dart';
import 'api/endpoint.dart';
import 'state/controller.dart';
import 'state/store.dart';
import 'ui/connect_screen.dart';
import 'ui/home_screen.dart';
import 'ui/settings_screen.dart';
import 'ui/theme.dart';

DuctbridgeClient defaultClient(Endpoint e) => DuctbridgeClient(e);

class DuctbridgeApp extends StatefulWidget {
  const DuctbridgeApp({
    super.key,
    required this.store,
    this.clientFactory = defaultClient,
    this.resolve = systemResolver,
  });

  final EndpointStore store;
  final ClientFactory clientFactory;
  final Resolver resolve;

  @override
  State<DuctbridgeApp> createState() => _DuctbridgeAppState();
}

class _DuctbridgeAppState extends State<DuctbridgeApp> {
  final _navigator = GlobalKey<NavigatorState>();
  bool _loaded = false;
  Endpoint? _endpoint;
  AirconController? _controller;

  @override
  void initState() {
    super.initState();
    widget.store.load().then((e) {
      if (!mounted) return;
      setState(() {
        _loaded = true;
        _use(e);
      });
    });
  }

  @override
  void dispose() {
    _controller?.dispose();
    super.dispose();
  }

  void _use(Endpoint? e) {
    _controller?.dispose();
    _endpoint = e;
    _controller = e == null ? null : AirconController(widget.clientFactory(e));
  }

  Future<void> _connected(Endpoint e) async {
    await widget.store.save(e);
    if (!mounted) return;
    setState(() => _use(e));
    _navigator.currentState?.popUntil((r) => r.isFirst);
  }

  Future<void> _forget() async {
    await widget.store.clear();
    if (!mounted) return;
    setState(() => _use(null));
    _navigator.currentState?.popUntil((r) => r.isFirst);
  }

  void _openSettings() {
    final e = _endpoint;
    final c = _controller;
    if (e == null || c == null) return;
    _navigator.currentState?.push(
      MaterialPageRoute<void>(
        builder: (_) => SettingsScreen(
          endpoint: e,
          controller: c,
          onForget: _forget,
          onChangeAddress: () => _navigator.currentState?.push(
            MaterialPageRoute<void>(
              builder: (_) => ConnectScreen(
                initial: e,
                clientFactory: widget.clientFactory,
                resolve: widget.resolve,
                onConnected: _connected,
              ),
            ),
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final Widget home;
    final c = _controller;
    if (!_loaded) {
      home = const Scaffold();
    } else if (c == null) {
      home = ConnectScreen(
        clientFactory: widget.clientFactory,
        resolve: widget.resolve,
        onConnected: _connected,
      );
    } else {
      home = HomeScreen(
        key: ObjectKey(c),
        controller: c,
        onOpenSettings: _openSettings,
      );
    }
    return MaterialApp(
      navigatorKey: _navigator,
      title: 'ductbridge',
      debugShowCheckedModeBanner: false,
      theme: buildTheme(Brightness.light),
      darkTheme: buildTheme(Brightness.dark),
      home: home,
    );
  }
}
