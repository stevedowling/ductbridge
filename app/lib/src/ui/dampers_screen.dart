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

class _ZoneLimitsState extends State<_ZoneLimits> {
  /// Being dragged, or asked for and not yet reported by the box.
  RangeValues? _shown;
  RangeValues? _asked;
  bool _busy = false;

  RangeValues get _reported => RangeValues(
    widget.zone.minDamper.toDouble(),
    widget.zone.maxDamper.toDouble(),
  );

  @override
  void didUpdateWidget(_ZoneLimits old) {
    super.didUpdateWidget(old);
    if (_asked == _reported) _asked = null;
  }

  Future<void> _send(RangeValues v) async {
    var max = v.end;
    if (widget.constant && max < widget.zone.maxDamper) {
      max = widget.zone.maxDamper.toDouble();
    }
    final want = RangeValues(v.start.clamp(0, max), max);
    if (want == _reported) {
      setState(() => _shown = null);
      return;
    }
    setState(() {
      _busy = true;
      _shown = want;
    });
    try {
      await widget.admin.setDampers(
        widget.zone.number,
        want.start.round(),
        want.end.round(),
      );
      _asked = want;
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
          if (_asked != null)
            Text(
              'Asked for ${_asked!.start.round()}–${_asked!.end.round()} %; '
              'waiting for the control box',
              style: text.bodySmall,
            ),
        ],
      ),
    );
  }
}
