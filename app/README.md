# ductbridge app

A companion app for phones, tablets and Linux desktops that controls a
ductbridge. Built with Flutter: Android, iOS and Linux from one code base.

It uses ductbridge's tablet API (port 2025), the same requests the official
apps and Home Assistant make, plus ductbridge's own settings behind its web
app's login. Editing events needs ductbridge 0.11 or later (`/setMonitor`);
zone balancing and the sensor history need 0.12; everything else works with
older versions.

## What it does

- Power, mode (cool, heat, fan, dry, auto), fan speed (low, medium, high,
  auto) and the setpoint, in 0.5 ° steps from 16 to 32 °C. There is one
  Auto for the mode and one for the fan; Settings → Auto mode and fan
  chooses what each does (see below).
- Zones: open and close; setpoint for zones with a sensor, damper percent for
  the rest; choose which room's sensor the unit follows (MyZone, the target icon; it can be moved to another room, not switched off, and its room cannot be closed). Long-press
  a zone to rename it.
- Timers to turn the unit on or off later.
- Comfort features ductbridge offers on the system: climate control, quiet
  night, fresh air, each with a line saying what it does. Features
  ductbridge does not report are hidden.
- Scenes: runs the scenes saved on ductbridge, and undoes the last one. The
  Scenes screen (app bar) adds, edits and deletes them: aircon and zone
  settings (each "No change" or a value), and a schedule (days, start time,
  optional off time). The built-ins MyWelcome, MyGoodbye, MyEco and MySunset
  keep their names; set them up or clear them.
- Events (app bar): when any open room with a sensor goes above or below a
  temperature, on chosen days and hours, apply aircon settings. Switch each
  on or off from the list. Triggers and actions set in another app are kept
  but ductbridge does not act on them (the editor says so).
- Filter reminder with reset, and the unit's error code.
- Settings:
  - **ductbridge login**: the same username and password as ductbridge's
    web app, kept in the platform keystore. Needed for the settings below
    (each says "Log in to ductbridge to change this" until then). If no
    login is set up yet, set one up in the web app first; with
    `web_auth = off` nothing is asked.
  - **System name** (`setAircon` `system.name`).
  - **Auto mode and fan** (no login needed): Auto mode is either the unit's
    own auto or room sensors (MyAuto, with its cool and heat targets); Auto
    fan is either the unit's own auto fan or room sensors (MyFan). These are
    the official app's MyAuto and MyFan options (`myAutoModeEnabled`,
    `aaAutoFanModeEnabled`), so a change shows there and in Home Assistant
    too. Switching while on Auto changes the running mode or fan at once.
    When ductbridge (0.13 or later, `GET /ductbridge/capabilities`, asked
    once per connection) says the unit has no automatic fan, "unit decides"
    is greyed out and the main screen shows no fan Auto unless MyFan is on;
    if the box refused the automatic fan, a warning points at `auto_fan`.
    MyFan left out of ductbridge's `features` hides its choice.
  - **Status**: control box firmware, unit type, activation (a warning when
    an activation code is set), wireless System ID, zones, constant zones,
    error code; with the login also ductbridge's version, the transport
    (older XML box or newer register box), session and unit id.
  - **Sensors**: each zone's temperature, signal strength, low battery and
    sensor clash. With the login: how long since a reading changed, "sensor
    may be missing", and the last 20 sensor events.
  - **Quiet night** (MySleep\$aver): window, night mode (fan only or low
    fan), cool enough, too warm, minimum minutes between switches, and per
    room: ignore, or its own margins.
  - **Auto fan tuning** (MyFan): the speed thresholds, with reset to
    defaults, and room weights (needs ductbridge 0.14): the open rooms'
    total weight caps the speed, so a small room alone stays quiet.
  - **Zone balancing**: each zone's damper limits (min/max, 5 % steps), an
    installer setting. A constant zone's maximum can only be raised. The
    values shown are what the control box reports; a change shows once
    the box has taken it.

Changes show at once and are confirmed by the next poll (every 4 s while the
app is open; polling stops in the background). If the control box does not
confirm a change within 25 s, the app shows what the box reports again and
says so. Setpoint and damper changes are debounced into one request.

Phones get one column; tablets and desktop windows 840 px and wider show the
controls next to the zones.

## Connections

- **Home**: ductbridge's address on your network (or over a VPN into it).
- **Remote**: ductbridge published through a Cloudflare Tunnel and
  protected by Cloudflare Access with a service token. Set up in Settings,
  Remote access (or "Away from home?" on first launch); the Pi side is in
  [INSTALL.md](../packaging/INSTALL.md#cloudflare-access-companion-app-only).

Either or both. With both, polls try home first (3 s timeout), fall back
to Cloudflare, and try home again every minute; the app bar shows a cloud
while it is going through Cloudflare. A change that cannot reach home is
resent through Cloudflare (it carries absolute values, so twice is
harmless); a scene is not.

## Security

- ductbridge's own settings sit behind its web login. The app logs in with
  `POST /ductbridge/login`. The username, password and session cookie are
  kept in the platform keystore (as the service token) and sent only to
  ductbridge (home address or the Cloudflare address); the session is
  reused across app starts. The app logs in again when the session has
  expired, but never retries a login ductbridge refused (each failure
  counts towards its lockout, which would also lock out the web app):
  log in again in Settings. "Forget the login" ends the session on
  ductbridge too; "Forget this ductbridge" also forgets the login.

- ductbridge's tablet API is plain HTTP with no login, as the original
  tablet's was. For the home connection the app refuses any address that is
  not on a private network (RFC 1918, carrier-grade NAT for VPNs such as
  Tailscale, link-local, loopback, IPv6 ULA). Host names are resolved and
  every address must be private. The check runs before every request, not
  only when the address is entered, and the app connects to the address it
  checked, so a saved name that later resolves to the internet gets nothing.
- Remote is HTTPS only, with the usual certificate checks. The service
  token (`CF-Access-Client-Id`, `CF-Access-Client-Secret`) is sent only to
  the remote address, and is kept in the platform keystore: Keychain on
  iOS (this device only, not synced), Android Keystore-backed storage, the
  Secret Service on Linux (needs GNOME Keyring or KWallet running; without
  one the app refuses to save it rather than store it in plain text).
  Access refusing the token (a redirect, 401 or 403) is reported as such.
  Revoke the token in Cloudflare if a device is lost.
- Redirects are never followed (so the token cannot be sent anywhere else),
  replies are size-limited (2 MiB), and a request that takes longer than
  its timeout is aborted.
- Android backups are off. Android allows cleartext HTTP (needed for the
  home API); iOS allows only local networking (`NSAllowsLocalNetworking`)
  over plain HTTP and asks for local network access on first use.

## Install on Linux

Each app release (`app-v…`) has, for 64-bit x86:

- an **AppImage** (`ductbridge-app-v…-x86_64.AppImage`) for any
  distribution (Arch, CachyOS, Fedora, …): make it executable
  (`chmod +x`) and run it, or add it to an AppImage manager such as Gear
  Lever for a menu entry. It uses the system's GTK 3 and libsecret.
- a **`.deb`** for Debian, Ubuntu and derivatives.
- the plain bundle (`ductbridge-app-linux-x64.tar.gz`).

The `.deb`: download it from the release page, then:

```sh
sudo apt install ./ductbridge-app-v1.3.2_amd64.deb
```

(use the file name you downloaded; the `./` matters). It installs to
`/opt/ductbridge-app`, adds "ductbridge" to the applications menu and
`ductbridge-app` to the path, and pulls in GTK and libsecret. Saved logins
and remote-access tokens need a Secret Service (GNOME Keyring, recommended
by the package, or KWallet). Update by installing a newer `.deb` the same
way; remove with `sudo apt remove ductbridge-app`. The tarball holds the same
bundle; extract it and run `bundle/ductbridge-app` (needs GTK 3 and
libsecret).

On a Wayland desktop the app runs through XWayland (it drew far too big
natively on KDE Plasma with fractional scaling); `GDK_BACKEND=wayland`
runs it natively.

## Build

Flutter 3.50 or later.

```sh
cd app
flutter pub get
flutter test
flutter run                      # a connected phone, emulator or Linux
flutter build apk --release      # Android
flutter build linux --release    # Linux (needs clang, cmake, ninja, libgtk-3-dev, libsecret-1-dev)
flutter build ios --release      # iOS (on a Mac, with your signing team set in Xcode)
```

CI (`.github/workflows/app.yml`) checks formatting, analysis and tests, and
builds a Linux bundle, `.deb` (`tool/build_deb.sh`) and AppImage
(`tool/build_appimage.sh`) and an Android APK as artifacts, on pull requests that
touch the app. On merge to main, if the `version` in `pubspec.yaml` has no
`app-v` tag yet (e.g. `app-v1.1.0`), `app-release.yml` runs the same checks
and builds (without iOS), tags it and attaches them to a GitHub release:
bump the version to release; other merges build nothing. The iOS build is
a compile check only (pull requests); installing
on an iPhone needs your own Apple developer signing.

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
lib/src/app.dart              app shell: saved connections → setup or home
lib/src/api/endpoint.dart     home and Access endpoints, parsing, private check
lib/src/api/client.dart       getSystemData, setAircon, runScene; Access errors
lib/src/api/failover.dart     home first, Cloudflare as fallback
lib/src/model/system.dart     tolerant parsing of getSystemData
lib/src/state/controller.dart polling, optimistic changes, debounced sends
lib/src/state/pending.dart    pending changes until ductbridge shows them
lib/src/state/store.dart      saved connections; token in the keystore
lib/src/ui/                   screens and widgets
tool/make_icon.py             regenerates the launcher icons
test/                         unit and widget tests (fake ductbridge)
```
