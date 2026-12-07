import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../model/system.dart';
import '../state/admin.dart';
import '../state/controller.dart';
import 'admin_widgets.dart';

/// Settings → Zone balancing: each zone's damper limits (min/max opening).
/// Installer settings; behind ductbridge's login. The values shown are
/// what the control box reports: a change shows once the box has taken it.
class DampersScreen extends StatelessWidget {
  const DampersScreen({
    super.key,
    required this.controller,
    required this.admin,
  });

  final AirconController controller;
  final DuctbridgeAdmin admin;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('Zone balancing')),
      body: AdminGate(
        admin: admin,
        child: ListenableBuilder(
          listenable: controller,
          builder: (context, _) {
            final ac = controller.data?.aircon;
            if (ac == null) {
              return const Center(child: CircularProgressIndicator());
            }
            final consts = ac.info.constantZones;
            return ListView(
              padding: const EdgeInsets.only(bottom: 24),
              children: [
                Padding(
                  padding: const EdgeInsets.all(16),
                  child: Text(
                    'Installer settings: how far each zone\'s damper may '
                    'close and open. Wrong limits can make rooms too hot '
                    'or cold, or starve the unit of air. '
                    '${consts.isEmpty ? '' : 'The constant zone${consts.length > 1 ? 's' : ''} '
                              '(${consts.join(', ')}) keep${consts.length > 1 ? '' : 's'} air '
                              'flowing through the unit when other zones close, so '
                              'its maximum can only be raised. '}'
                    'Changes show once the control box reports them.',
                  ),
                ),
                for (final z in ac.zones)
                  _ZoneLimits(
                    key: ValueKey('dampers-${z.number}'),
                    zone: z,
                    constant: consts.contains(z.number),
                    admin: admin,
                  ),
              ],
            );
          },
        ),
      ),
    );
  }
}

class _ZoneLimits extends StatefulWidget {
  const _ZoneLimits({
    super.key,
    required this.zone,
    required this.constant,
    required this.admin,
  });

  final Zone zone;
  final bool constant;
  final DuctbridgeAdmin admin;

  @override
  State<_ZoneLimits> createState() => _ZoneLimitsState();
}

/// How long to wait for the box to report new limits before saying so.
const damperReportWait = Duration(seconds: 30);

/// The nearest multiple of 5 (ductbridge only takes 5 % steps); [up]
/// rounds up instead.
int snap5(double v, {bool up = false}) {
  final n = up ? (v / 5).ceil() : (v / 5).round();
  return (n * 5).clamp(0, 100);
}

class _ZoneLimitsState extends State<_ZoneLimits> {
  /// Being dragged.
  RangeValues? _shown;

  /// Asked for and not yet reported by the box.
  RangeValues? _asked;
  bool _notTaken = false;
  bool _busy = false;
  Timer? _wait;

  @override
  void dispose() {
    _wait?.cancel();
    super.dispose();
  }

  RangeValues get _reported => _reportedOf(widget.zone);

  @override
  void didUpdateWidget(_ZoneLimits old) {
    super.didUpdateWidget(old);
    if (_asked == _reported) {
      _asked = null;
      _wait?.cancel();
    }
    if (_reported != _reportedOf(old.zone)) _notTaken = false;
  }

  /// What the box reports; a min above the max (misconfigured) is shown
  /// as the max, since a slider's start cannot pass its end.
  static RangeValues _reportedOf(Zone z) => RangeValues(
    (z.minDamper < z.maxDamper ? z.minDamper : z.maxDamper).toDouble(),
    z.maxDamper.toDouble(),
  );

  Future<void> _send(RangeValues v) async {
    // 5 % steps, also for a reported value that is not one (e.g. 92).
    final constant = widget.constant;
    var max = snap5(v.end, up: constant);
    if (constant && max < widget.zone.maxDamper) {
      max = snap5(widget.zone.maxDamper.toDouble(), up: true);
    }
    final min = snap5(v.start).clamp(0, max);
    final want = RangeValues(min.toDouble(), max.toDouble());
    // Only a repeat of what this screen just asked for is skipped. Anything
    // else is sent, even the reported values: a change asked for earlier
    // (another visit, the web app) may still be on its way, and ductbridge
    // undoes it, or writes nothing when nothing is pending.
    if (want == _asked) {
      setState(() => _shown = null);
      return;
    }
    setState(() {
      _busy = true;
      _shown = want;
      _notTaken = false;
    });
    try {
      await widget.admin.setDampers(
        widget.zone.number,
        want.start.round(),
        want.end.round(),
      );
      _asked = want == _reported ? null : want;
      _wait?.cancel();
      if (_asked != null) {
        _wait = Timer(damperReportWait, () {
          if (!mounted || _asked == null) return;
          setState(() {
            _asked = null;
            _notTaken = true;
          });
        });
      }
    } on Object catch (e) {
      if (mounted) showError(context, e);
    }
    if (!mounted) return;
    setState(() {
      _busy = false;
      _shown = null;
    });
  }

  @override
  Widget build(BuildContext context) {
    final z = widget.zone;
    final v = _shown ?? _reported;
    final text = Theme.of(context).textTheme;
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(
                  '${z.name}${widget.constant ? ' · constant zone' : ''}',
                  style: text.titleSmall,
                ),
              ),
              Text('${v.start.round()}–${v.end.round()} %'),
            ],
          ),
          RangeSlider(
            values: v,
            min: 0,
            max: 100,
            divisions: 20,
            labels: RangeLabels('${v.start.round()} %', '${v.end.round()} %'),
            onChanged: _busy
                ? null
                : (r) {
                    if (widget.constant && r.end < z.maxDamper) {
                      r = RangeValues(
                        r.start.clamp(0, z.maxDamper.toDouble()),
                        z.maxDamper.toDouble(),
                      );
                    }
                    setState(() => _shown = r);
                  },
            onChangeEnd: _busy ? null : _send,
          ),
          if (z.minDamper > z.maxDamper)
            Text(
              'The control box reports min ${z.minDamper} % above max '
              '${z.maxDamper} %. Changing either end sets both, with the '
              'min at most the max.',
              style: text.bodySmall?.copyWith(
                color: Theme.of(context).colorScheme.error,
              ),
            ),
          if (_asked != null)
            Text(
              'Asked for ${_asked!.start.round()}–${_asked!.end.round()} %; '
              'waiting for the control box',
              style: text.bodySmall,
            )
          else if (_notTaken)
            Text(
              'The control box has not reported the new limits',
              style: text.bodySmall?.copyWith(
                color: Theme.of(context).colorScheme.error,
              ),
            ),
        ],
      ),
    );
  }
}
