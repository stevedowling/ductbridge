import 'package:material_ui/material_ui.dart';

import '../model/system.dart';

const _seed = Color(0xFF2F7DE1);

ThemeData buildTheme(Brightness b) {
  final scheme = ColorScheme.fromSeed(seedColor: _seed, brightness: b);
  return ThemeData(
    colorScheme: scheme,
    visualDensity: VisualDensity.standard,
    cardTheme: const CardThemeData(
      elevation: 0,
      margin: EdgeInsets.zero,
      clipBehavior: Clip.antiAlias,
    ),
    snackBarTheme: const SnackBarThemeData(behavior: SnackBarBehavior.floating),
    segmentedButtonTheme: SegmentedButtonThemeData(
      style: ButtonStyle(
        visualDensity: VisualDensity.comfortable,
        tapTargetSize: MaterialTapTargetSize.padded,
      ),
    ),
  );
}

/// The accent for a mode: blue cool, orange heat and so on. Null (off, or
/// an unknown mode) uses the theme's neutral colours.
Color? modeColor(Mode? m) => switch (m) {
  Mode.cool => const Color(0xFF2F7DE1),
  Mode.heat => const Color(0xFFE8681A),
  Mode.vent => const Color(0xFF17A398),
  Mode.dry => const Color(0xFF8E6CD8),
  Mode.auto || Mode.myAuto => const Color(0xFF3D9A5B),
  null => null,
};

/// A colour scheme tinted by [m], for the parts of the screen that show
/// the aircon's state.
ColorScheme modeScheme(BuildContext context, Mode? m, {required bool on}) {
  final base = Theme.of(context).colorScheme;
  final c = on ? modeColor(m) : null;
  if (c == null) return base;
  return ColorScheme.fromSeed(seedColor: c, brightness: base.brightness);
}

String modeLabel(Mode m) => switch (m) {
  Mode.cool => 'Cool',
  Mode.heat => 'Heat',
  Mode.vent => 'Fan',
  Mode.dry => 'Dry',
  Mode.auto => 'Auto',
  Mode.myAuto => 'Smart',
};

/// What the unit is doing, e.g. "Cooling".
String modeDoing(Mode? m) => switch (m) {
  Mode.cool => 'Cooling',
  Mode.heat => 'Heating',
  Mode.vent => 'Fan only',
  Mode.dry => 'Drying',
  Mode.auto => 'Auto',
  Mode.myAuto => 'Smart auto',
  null => 'On',
};

IconData modeIcon(Mode m) => switch (m) {
  Mode.cool => Icons.ac_unit,
  Mode.heat => Icons.local_fire_department_outlined,
  Mode.vent => Icons.air,
  Mode.dry => Icons.water_drop_outlined,
  Mode.auto => Icons.autorenew,
  Mode.myAuto => Icons.auto_awesome_outlined,
};

String fanLabel(Fan f) => switch (f) {
  Fan.low => 'Low',
  Fan.medium => 'Med',
  Fan.high => 'High',
  Fan.auto => 'Auto',
  Fan.smart => 'Smart',
};

String formatTemp(double t) => '${t.toStringAsFixed(1)}°';

/// "45 min", "2 h", "1 h 30 min".
String formatMinutes(int m) {
  final h = m ~/ 60;
  final r = m % 60;
  if (h == 0) return '$r min';
  return r == 0 ? '$h h' : '$h h $r min';
}
