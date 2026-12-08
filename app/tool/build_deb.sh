#!/bin/sh
# Package the Linux release bundle as a .deb (amd64).
#
#   tool/build_deb.sh BUNDLE_DIR VERSION OUT.deb
#
# BUNDLE_DIR is `flutter build linux --release`'s bundle
# (build/linux/x64/release/bundle); VERSION is app/pubspec.yaml's, e.g.
# 1.3.0+4. Installs to /opt/ductbridge-app with /usr/bin/ductbridge-app, a
# menu entry and an icon. Run from app/.
set -eu
bundle=$1 version=$2 out=$3
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT

mkdir -p "$root/DEBIAN" "$root/opt" "$root/usr/bin" \
  "$root/usr/share/applications" "$root/usr/share/pixmaps"
cp -r "$bundle" "$root/opt/ductbridge-app"
ln -s /opt/ductbridge-app/ductbridge-app "$root/usr/bin/ductbridge-app"
cp ios/Runner/Assets.xcassets/AppIcon.appiconset/Icon-App-1024x1024@1x.png \
  "$root/usr/share/pixmaps/ductbridge-app.png"
cat > "$root/usr/share/applications/dev.ductbridge.ductbridge_app.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=ductbridge
Comment=Control the air conditioning through ductbridge
Exec=ductbridge-app
Icon=ductbridge-app
Terminal=false
Categories=Utility;
StartupWMClass=ductbridge-app
DESKTOP
size=$(du -sk "$root" | cut -f1)
cat > "$root/DEBIAN/control" <<CONTROL
Package: ductbridge-app
Version: $version
Architecture: amd64
Maintainer: ductbridge <noreply@users.noreply.github.com>
Installed-Size: $size
Depends: libgtk-3-0t64 | libgtk-3-0, libsecret-1-0
Recommends: gnome-keyring
Section: utils
Priority: optional
Description: companion app for ductbridge
 Controls an air-conditioning system through ductbridge's local API
 (zones, modes, scenes, events and ductbridge's own settings).
CONTROL
chmod -R u+rwX,go+rX,go-w "$root"
dpkg-deb --build --root-owner-group "$root" "$out"
