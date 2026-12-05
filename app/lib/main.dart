import 'package:material_ui/material_ui.dart';

import 'src/app.dart';
import 'src/state/store.dart';

void main() {
  runApp(DuctbridgeApp(store: PrefsSettingsStore()));
}
