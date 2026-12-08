#!/bin/sh
# Package the Linux release bundle as an AppImage (x86_64).
#
#   tool/build_appimage.sh BUNDLE_DIR OUT.AppImage APPIMAGETOOL RUNTIME
#
# BUNDLE_DIR is `flutter build linux --release`'s bundle; APPIMAGETOOL is
# appimagetool (https://github.com/AppImage/appimagetool) and RUNTIME the
# type2 runtime it embeds (https://github.com/AppImage/type2-runtime; given,
# so the tool does not download one). GTK 3 and
# libsecret come from the system, as for the .deb and the tarball. Run from
# app/.
set -eu
bundle=$1 out=$2 tool=$3 runtime=$4
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
app="$dir/ductbridge-app.AppDir"

mkdir -p "$app/usr/lib"
cp -r "$bundle" "$app/usr/lib/ductbridge-app"
cat > "$app/AppRun" <<'APPRUN'
#!/bin/sh
here=$(dirname "$(readlink -f "$0")")
exec "$here/usr/lib/ductbridge-app/ductbridge-app" "$@"
APPRUN
chmod 755 "$app/AppRun"
cp ios/Runner/Assets.xcassets/AppIcon.appiconset/Icon-App-1024x1024@1x.png \
  "$app/ductbridge-app.png"
cat > "$app/ductbridge-app.desktop" <<DESKTOP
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
# No FUSE on CI runners: let the tool extract itself instead.
APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 "$tool" --no-appstream \
  --runtime-file "$runtime" "$app" "$out"
