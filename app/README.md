# ductbridge app

A companion app for phones, tablets and Linux desktops that controls a
ductbridge. Built with Flutter: Android, iOS and Linux from one code base.

It uses ductbridge's tablet API (port 2025), the same requests the official
apps and Home Assistant make, so it needs nothing new on the Pi.

## What it does

- Power, mode (cool, heat, fan, dry, auto, and smart auto where ductbridge
  offers it), fan speed and the setpoint, in 0.5 ° steps from 16 to 32 °C.
- Zones: open and close; setpoint for zones with a sensor, damper percent for
  the rest; choose which room's sensor the unit follows (the star). Long-press
  a zone to rename it.
- Timers to turn the unit on or off later.
- Comfort features ductbridge offers on the system: climate control, quiet
  night, smart fan, fresh air. Features ductbridge does not report are hidden.
- Scenes: runs the scenes saved on ductbridge, and undoes the last one.
- Filter reminder with reset, and the unit's error code.

Changes show at once and are confirmed by the next poll (every 4 s while the
app is open; polling stops in the background). If the control box does not
confirm a change within 25 s, the app shows what the box reports again and
says so. Setpoint and damper changes are debounced into one request.

Phones get one column; tablets and desktop windows 840 px and wider show the
controls next to the zones.

## Security

- **v1 is direct only.** ductbridge's tablet API is plain HTTP with no
  login, as the original tablet's was. The app refuses any address that is
  not on a private network (RFC 1918, carrier-grade NAT for VPNs such as
  Tailscale, link-local, loopback, IPv6 ULA). Host names are resolved and
  every address must be private. To use it away from home, use a VPN into
  your home network.
- The check runs before every request, not only when the address is
  entered, and the app connects to the address it checked, so a saved name
  that later resolves to the internet gets nothing.
- Redirects are never followed, replies are size-limited (2 MiB), and a
  request that takes longer than 8 s is aborted.
- The address is the only thing stored. Android backups are off.
- Android allows cleartext HTTP (needed for the API); iOS allows only local
  networking (`NSAllowsLocalNetworking`) and asks for local network access
  on first use.

## Roadmap: v2, remote access through Cloudflare Access

ductbridge behind a Cloudflare Tunnel, protected by Cloudflare Access with a
service token. The app sends `CF-Access-Client-Id` and
`CF-Access-Client-Secret` on every request over HTTPS. The groundwork is in
place: `Endpoint.headers` is sent with every request and redirects are not
followed, so the token cannot leak to another host. Still to do: a second
endpoint kind (HTTPS URL + token), token storage in the platform keystore
(Keychain, Android Keystore, libsecret), and switching between home and
remote automatically.

## Build

Flutter 3.50 or later.

```sh
cd app
flutter pub get
flutter test
flutter run                      # a connected phone, emulator or Linux
flutter build apk --release      # Android
flutter build linux --release    # Linux (needs clang, cmake, ninja, libgtk-3-dev)
flutter build ios --release      # iOS (on a Mac, with your signing team set in Xcode)
```

CI (`.github/workflows/app.yml`) checks formatting, analysis and tests, and
builds a Linux bundle and an Android APK as artifacts. The iOS build there is a compile
check only; installing on an iPhone needs your own Apple developer signing.

### Android signing

Android only installs an update signed with the same key as the installed
app. Create a key once and give it to CI as repository secrets; until then
each CI run signs with a throwaway key, and moving to a newer APK means
uninstalling first (and entering the address again).

```sh
keytool -genkeypair -v -keystore upload.jks -keyalg RSA -keysize 4096 \
  -validity 10000 -alias upload
base64 -w0 upload.jks   # → secret ANDROID_KEYSTORE_BASE64
```

Secrets: `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`,
`ANDROID_KEY_ALIAS` (`upload`), and `ANDROID_KEY_PASSWORD` if it differs
from the keystore password. Keep `upload.jks` somewhere safe and out of the
repository. Local release builds use the same key through
`android/key.properties` (git-ignored).

To try it without hardware, run `ductbridge --simulate --http-bind
127.0.0.1:2025` and connect the app (on the same machine) to `127.0.0.1`.

## Layout

```
lib/main.dart                 entry point
lib/src/app.dart              app shell: saved address → connect or home
lib/src/api/endpoint.dart     address parsing, private-network check
lib/src/api/client.dart       getSystemData, setAircon, runScene
lib/src/model/system.dart     tolerant parsing of getSystemData
lib/src/state/controller.dart polling, optimistic changes, debounced sends
lib/src/state/pending.dart    pending changes until ductbridge shows them
lib/src/state/store.dart      saved address
lib/src/ui/                   screens and widgets
test/                         unit and widget tests (fake ductbridge)
```
