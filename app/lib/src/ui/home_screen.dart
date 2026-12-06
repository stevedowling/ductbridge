import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../api/client.dart' show Via;
import '../model/system.dart';
import '../state/controller.dart';
import 'climate_card.dart';
import 'controls.dart';
import 'events_screen.dart';
import 'scenes_screen.dart';
import 'zone_card.dart';

/// Width from which the screen shows controls and zones side by side
/// (tablets, desktop).
const double wideLayout = 840;

class HomeScreen extends StatefulWidget {
  const HomeScreen({
    super.key,
    required this.controller,
    required this.onOpenSettings,
  });

  final AirconController controller;
  final VoidCallback onOpenSettings;

  @override
  State<HomeScreen> createState() => _HomeScreenState();
}

class _HomeScreenState extends State<HomeScreen> {
  late final AppLifecycleListener _lifecycle;
  StreamSubscription<String>? _messages;

  AirconController get c => widget.controller;

  @override
  void initState() {
    super.initState();
    _lifecycle = AppLifecycleListener(
      onResume: () {
        c.start();
        unawaited(c.refresh());
      },
      onHide: c.pause,
    );
    _messages = c.messages.listen(_show);
    c.start();
  }

  @override
  void dispose() {
    _lifecycle.dispose();
    unawaited(_messages?.cancel());
    super.dispose();
  }

  void _show(String m) {
    if (!mounted) return;
    ScaffoldMessenger.of(context)
      ..hideCurrentSnackBar()
      ..showSnackBar(SnackBar(content: Text(m)));
  }

  void _push(Widget screen) =>
      Navigator.of(context)
          .push(MaterialPageRoute<void>(builder: (_) => screen));

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: c,
      builder: (context, _) {
        final data = c.data;
        return Scaffold(
          appBar: AppBar(
            title: Text(data?.name ?? 'ductbridge'),
            actions: [
              if (c.via == Via.remote)
                const Tooltip(
                  message: 'Connected through Cloudflare',
                  child: Padding(
                    padding: EdgeInsets.symmetric(horizontal: 8),
                    child: Icon(Icons.cloud_done_outlined),
                  ),
                ),
              if (data != null) ...[
                IconButton(
                  icon: const Icon(Icons.auto_awesome_outlined),
                  tooltip: 'Scenes',
                  onPressed: () => _push(ScenesScreen(controller: c)),
                ),
                IconButton(
                  icon: const Icon(Icons.bolt_outlined),
                  tooltip: 'Events',
                  onPressed: () => _push(EventsScreen(controller: c)),
                ),
              ],
              IconButton(
                icon: const Icon(Icons.settings_outlined),
                tooltip: 'Settings',
                onPressed: widget.onOpenSettings,
              ),
            ],
          ),
          body: data == null ? _Waiting(controller: c) : _body(context, data),
        );
      },
    );
  }

  Widget _body(BuildContext context, SystemData data) {
    final info = data.aircon.info;
    final control = <Widget>[
      ClimateCard(controller: c, data: data),
      AlertCards(controller: c, info: info),
      Section(
        title: 'Mode',
        child: ModeSelector(controller: c, info: info),
      ),
      Section(
        title: 'Fan',
        child: FanSelector(controller: c, info: info),
      ),
    ];
    final extras = <Widget>[
      FeatureList(controller: c, info: info),
      SceneChips(controller: c, scenes: data.scenes),
    ];

    final content = LayoutBuilder(
      builder: (context, box) {
        final wide = box.maxWidth >= wideLayout;
        final pad = wide ? 24.0 : 16.0;
        final zones = _ZoneGrid(controller: c, data: data);
        if (!wide) {
          return RefreshIndicator(
            onRefresh: c.refresh,
            child: CustomScrollView(
              slivers: [
                SliverPadding(
                  padding: EdgeInsets.fromLTRB(pad, 8, pad, 0),
                  sliver: SliverList.list(
                    children: [
                      ...control,
                      if (data.aircon.zones.isNotEmpty)
                        const Section(title: 'Zones', child: SizedBox()),
                    ],
                  ),
                ),
                SliverPadding(
                  padding: EdgeInsets.symmetric(horizontal: pad),
                  sliver: zones.sliver(),
                ),
                SliverPadding(
                  padding: EdgeInsets.fromLTRB(pad, 0, pad, 32),
                  sliver: SliverList.list(children: extras),
                ),
              ],
            ),
          );
        }
        return Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            SizedBox(
              width: 420,
              child: ListView(
                padding: EdgeInsets.fromLTRB(pad, 8, 12, 32),
                children: [...control, ...extras],
              ),
            ),
            Expanded(
              child: CustomScrollView(
                slivers: [
                  SliverPadding(
                    padding: EdgeInsets.fromLTRB(12, 8, pad, 0),
                    sliver: const SliverToBoxAdapter(
                      child: Section(title: 'Zones', child: SizedBox()),
                    ),
                  ),
                  SliverPadding(
                    padding: EdgeInsets.fromLTRB(12, 0, pad, 32),
                    sliver: zones.sliver(),
                  ),
                ],
              ),
            ),
          ],
        );
      },
    );

    return Column(
      children: [
        _LinkBanner(controller: c),
        Expanded(
          // Dimmed, but still scrollable and refreshable while
          // disconnected; changes are refused with a message.
          child: AnimatedOpacity(
            duration: const Duration(milliseconds: 200),
            opacity: c.canControl ? 1 : 0.5,
            child: content,
          ),
        ),
      ],
    );
  }
}

class _ZoneGrid {
  const _ZoneGrid({required this.controller, required this.data});

  final AirconController controller;
  final SystemData data;

  Widget sliver() {
    final info = data.aircon.info;
    final mode = info.mode;
    final canPick =
        info.climateControl != true &&
        (mode == Mode.cool || mode == Mode.heat || mode == Mode.auto);
    const gap = 12.0;
    return SliverLayoutBuilder(
      builder: (context, constraints) {
        final w = constraints.crossAxisExtent;
        final columns = ((w + gap) / (zoneCardMinWidth + gap)).floor().clamp(
          1,
          4,
        );
        return SliverGrid.builder(
          gridDelegate: SliverGridDelegateWithFixedCrossAxisCount(
            crossAxisCount: columns,
            mainAxisExtent: zoneCardHeight,
            mainAxisSpacing: gap,
            crossAxisSpacing: gap,
          ),
          itemCount: data.aircon.zones.length,
          itemBuilder: (context, i) {
            final z = data.aircon.zones[i];
            return ZoneCard(
              key: ValueKey(z.key),
              controller: controller,
              zone: z,
              isMyZone: info.myZone == z.number,
              canBeMyZone: canPick,
              smartAuto: mode == Mode.myAuto,
            );
          },
        );
      },
    );
  }
}

/// Shown above stale data when ductbridge cannot be reached.
class _LinkBanner extends StatelessWidget {
  const _LinkBanner({required this.controller});

  final AirconController controller;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final show =
        controller.link == LinkState.unreachable ||
        controller.link == LinkState.notReady;
    return AnimatedSize(
      duration: const Duration(milliseconds: 200),
      child: !show
          ? const SizedBox(width: double.infinity)
          : Material(
              color: scheme.errorContainer,
              child: ListTile(
                leading: Icon(Icons.cloud_off, color: scheme.onErrorContainer),
                title: Text(
                  controller.link == LinkState.notReady
                      ? 'ductbridge is not ready'
                      : 'Connection lost',
                  style: TextStyle(color: scheme.onErrorContainer),
                ),
                subtitle: Text(
                  '${controller.linkMessage ?? ''}. Retrying…',
                  style: TextStyle(color: scheme.onErrorContainer),
                ),
              ),
            ),
    );
  }
}

/// Before the first good reply.
class _Waiting extends StatelessWidget {
  const _Waiting({required this.controller});

  final AirconController controller;

  @override
  Widget build(BuildContext context) {
    final text = Theme.of(context).textTheme;
    final msg = controller.linkMessage;
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(32),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (controller.link == LinkState.connecting ||
                controller.link == LinkState.notReady)
              const CircularProgressIndicator()
            else
              const Icon(Icons.cloud_off, size: 48),
            const SizedBox(height: 24),
            Text(switch (controller.link) {
              LinkState.notReady => 'ductbridge is starting up',
              LinkState.unreachable => 'Cannot reach ductbridge',
              _ => 'Connecting…',
            }, style: text.titleMedium),
            if (msg != null) ...[
              const SizedBox(height: 8),
              Text(msg, textAlign: TextAlign.center),
            ],
            if (controller.link == LinkState.unreachable) ...[
              const SizedBox(height: 16),
              FilledButton.tonal(
                onPressed: controller.refresh,
                child: const Text('Try again'),
              ),
            ],
          ],
        ),
      ),
    );
  }
}
