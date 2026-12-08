#include "my_application.h"

int main(int argc, char** argv) {
  // Prefer X11 (XWayland on a Wayland desktop): on KDE Plasma Wayland with
  // fractional scaling (e.g. 145 %) the app drew far too big natively,
  // and was right through XWayland. Wayland is still used when there is no
  // X server, and GDK_BACKEND=wayland still chooses it.
  gdk_set_allowed_backends("x11,wayland");
  g_autoptr(MyApplication) app = my_application_new();
  return g_application_run(G_APPLICATION(app), argc, argv);
}
