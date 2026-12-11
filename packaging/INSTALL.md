# Installing ductbridge on a Raspberry Pi

Target: Raspberry Pi 3 (or later), 64-bit Raspberry Pi OS Lite, wired
Ethernet, USB-RS485 adapter (FTDI or CH340).

> Nothing here has been tested against a real control box yet. Keep the
> original tablet so you can plug it back in.

> The phone app will only work on your home network after the swap, and push alerts stop. Both need Advantage Air's cloud, which only the original tablet is signed in to. To use the app from outside, make the Pi a VPN server, or for the companion app use Cloudflare Access: see [9. Use the app away from home](#9-use-the-app-away-from-home).

## 0. Try it without the hardware (optional)

`--simulate` runs ductbridge against a simulated control box (four zones,
two with temperature sensors) instead of the serial port. Use it to try
the phone app and Home Assistant before install day. It never touches the
bus, so the adapter doesn't need to be plugged in. `--simulate-legacy` does
the same with a simulated older box that only speaks XML (see "Older control
boxes" below).

On the Pi (or any 64-bit Linux machine on your network), with the service
stopped so port 2025 is free:

```bash
sudo systemctl stop ductbridge
```

```bash
ductbridge --simulate --state-file /tmp/ductbridge-sim.json --log-level debug
```

Then open the MyPlace app on a phone on the same network: it should find a
system called "ductbridge". Changes you make (on/off, mode, fan, zones,
names, timers, MyAuto, climate control) go to the simulated box and come
back as they would from a real one; zone temperatures drift towards their
setpoints while the unit runs. Stop with Ctrl-C. The `--state-file` keeps
the simulation's names and settings out of the real state file.

If the app does not find the system or something misbehaves, send the
terminal output (debug level logs every HTTP request).

## 1. Wiring

Check the pins with a multimeter first. The cable carries ~14 V DC on pin 5.

| RJ45 pin | Connect to adapter |
|---|---|
| 1 | B (+) |
| 2 | A (−) |
| 4 or 6 | GND |
| 5 | **nothing** |

## 2. Binaries

Download `ductbridge` and `ductbridge-monitor` (aarch64) from the GitHub
release or the CI run's artifact, then:

```bash
sudo install -m 755 ductbridge ductbridge-monitor /usr/local/bin/
```

## 3. Find the adapter

```bash
ls -l /dev/serial/by-id/
```

Use that `by-id` path in the config; `/dev/ttyUSB0` can move if another USB
serial device appears.

## 4. Watch the bus first (listen-only)

With the original tablet still connected:

```bash
sudo ductbridge-monitor /dev/serial/by-id/usb-XXXX
```

You should see `Ping` about once a second and the tablet's replies. No
frames, or only `BAD` frames, usually means A/B are swapped.

## 5. Install the service

```bash
sudo useradd --system --no-create-home --shell /usr/sbin/nologin ductbridge
```

```bash
sudo install -m 644 packaging/ductbridge.conf /etc/ductbridge.conf
```

```bash
sudo install -m 644 packaging/ductbridge.service /etc/systemd/system/
```

```bash
sudo systemctl daemon-reload && sudo systemctl enable --now ductbridge
```

```bash
journalctl -u ductbridge -f
```

Edit `/etc/ductbridge.conf` to set `port`. The default mode is
`listen-only`: the daemon learns registers from the tablet's traffic and never
transmits.

### Older control boxes (XML only)

Some control boxes only understand the older XML commands. ductbridge detects
this by itself and logs "using the legacy XML transport". `curl
http://localhost:2025/ductbridge/status` then shows `"transport":
"legacy-xml"`. Reading the system, on/off, fan speed, setpoints, zone open/close,
damper percentages and MyZone have been confirmed on a real box. Changing the
mode follows the published protocol. Only fresh air is not confirmed yet: the
log marks it "(unverified command)" when it is sent.

To report what an unsupported box says, run the read-only probe once, with the
original tablet unplugged and the service stopped:

```bash
sudo systemctl stop ductbridge
```

```bash
sudo ductbridge --probe probe.txt
```

It sends only read requests (`getSystemData`, `getZoneData`, `getClock`), takes
a few seconds and writes two files: `probe.txt`, with your system's
identifiers and names replaced (safe to share), and `probe.txt.raw` (keep
private). Plug the tablet back in afterwards.

## 6. Go active

1. Copy the original tablet's details into the config first: see [Keep your Home Assistant entities](#keep-your-home-assistant-entities). Then unplug the original tablet.
2. Set `mode = "active"` in `/etc/ductbridge.conf`.
3. `sudo systemctl restart ductbridge`

The log should show `session phase: Flushing`, `unit 07:xxxxx online` (or
`08:` on split systems), then `session phase: Steady`. A warning that
"another device is answering Pings" means the original tablet is still on the
bus: stop the service and unplug it.

To roll back: stop the service and plug the tablet back in.

## 7. HTTP API and Home Assistant

The daemon serves the tablet's local API on port 2025 (`http_bind`). Check
it from another machine on the LAN:

```bash
curl http://PI_ADDRESS:2025/getSystemData
```

It answers 503 until the bus has delivered the aircon status and every
zone's state (a few seconds after start). Set `system_name`, `aircon_name`
and `zone_names` in `/etc/ductbridge.conf`; the original tablet stored these
and they are not on the bus.

### Keep your Home Assistant entities

Home Assistant builds the unique id of the device and every entity from `system.rid` in `getSystemData` (or `system.mid` when the tablet has no `rid`). Do this while the original tablet is still plugged in, or every entity comes back under a new id and dashboards, automations and history that use the old ones stop working:

1. `curl http://TABLET_ADDRESS:2025/getSystemData` and copy `system.rid` (or `system.mid` if `rid` is empty) into `system_id` in `/etc/ductbridge.conf`. While you are there, copy `system.name`, the aircon's `info.name` and each zone's `name` into `system_name`, `aircon_name` and `zone_names`, and `system.aaServiceRev` into `aa_service_rev`.
2. Keep the existing **Advantage Air** integration entry; do not add a new one. Give the Pi the tablet's address by moving the tablet's DHCP reservation to the Pi's Ethernet MAC address. Home Assistant cannot change an existing entry's address: adding the integration again stops with "already configured". If you cannot reuse the address, delete the entry and add it again with the Pi's address. The unique ids stay the same because `system_id` matches, but check your dashboards and automations afterwards.

`system_id` is reported only as `system.rid`; it no longer sets `system.mid`. ductbridge reports `system.mid` and the aircon's `info.uid` as the original tablet did: on an older (XML) control box, the box's MAC address exactly as the box sends it; on a newer (register) box, the unit id as 5 hex digits. Nothing needs configuring for this.

Upgrading from ductbridge 0.14.0 or older changes `system.mid` (it used to be `system_id`) and, on an older (XML) box, `info.uid` (it used to be the last 5 digits of the MAC address). The phone app may list the system as new once after the upgrade: check that it still finds the system. Home Assistant is not affected, because it uses `system.rid`.

For a new setup, add the **Advantage Air** integration with the Pi's address and port 2025. Give the Pi a fixed address (DHCP reservation) first.

### Pi on a separate network (VLAN)

If the Pi sits on a different network from your phones, for example an IoT
VLAN, the phone app may not find it. It seems to look for the system on its own
network, and ductbridge does not announce itself. Two ways round it:

- Put the Pi on the network the original tablet was on, ideally at the
  tablet's old address. The app and Home Assistant then find it as before.
- Keep the Pi on its own network and let clients reach it at an address on
  theirs. On the router, add a destination NAT rule for the clients' network
  that sends TCP port 2025 for a spare address there (the tablet's old address
  is the obvious choice) to the Pi, and allow that traffic between the two
  networks in the firewall. Reported working with a UniFi gateway.

Either way, never forward port 2025 from the internet (WAN). The API has no
password, as on the original tablet: anyone who can reach it can control the
aircon. For access away from home use a VPN (section 9).

### Browsers and host names

A web page open in a browser on your network can also send requests to the
open API. ductbridge has two checks against this, and neither is complete:

- **Host names.** A page can point a domain of its own at the Pi (DNS
  rebinding) and then read the API's replies as well. ductbridge refuses
  requests for a host name that is not local (HTTP 421). The phone apps, Home
  Assistant and curl are not affected when they use the Pi's IP address (any
  subnet, such as 10.0.0.0/8 or 192.168.0.0/16, and IPv6), `localhost`, a name
  without a dot, or a name ending in `.local`, `.lan`, `.home`, `.home.arpa`,
  `.internal` or `.localdomain`.
- **Cross-site requests.** ductbridge refuses requests that the browser marks
  as coming from another site (HTTP 403). Browsers only mark requests to HTTPS
  addresses and `localhost`, so this protects the Cloudflare tunnel, not
  `http://<pi-address>:2025`.

Not covered: a page that knows or guesses the Pi's IP address can still make
the browser send a request to it, for example as an image, and ductbridge
cannot tell that from an app's request. The original tablet had the same
exposure, and the API cannot have a password because the official app and
Home Assistant do not send one. Keep the Pi on a network where you trust the
browsers, or on its own VLAN (above). Refusals are logged at most once a
minute.

If a client reaches the Pi by any other name, for example a Cloudflare tunnel's
host name or a router's own domain such as `pi.fritz.box`, add it to
`/etc/ductbridge.conf`:

```
allowed_hosts = "aircon.example.com, pi.fritz.box"
```

The log line "refused … (Host: …)" shows the name to add; the client gets HTTP
421. `block_cross_site =
off` and `host_check = off` switch the checks off (not recommended).

In listen-only mode the API is read-only: `setAircon` answers
`{"ack": false, "reason": "ductbridge is in listen-only mode"}`.

Supported tablet-side features (run by ductbridge, settings kept in
`/var/lib/ductbridge/state.json`): renaming the system, aircon and zones from
the app; on/off timers; climate control (automatic MyZone); MyAuto; quiet
night mode, the app's MySleep$aver (by the Pi's clock: check `timedatectl`
shows NTP on and the right time zone). Once the open rooms have cooled to
within 0.5 °C of their setpoints inside its window (default 22:00–06:00), it
switches to fan only (or, if set, keeps cooling on low fan); if a room gets
1.5 °C warmer than its setpoint it resumes cooling, and switches back once
cool, at most every 20 minutes. Rooms can have their own margins or be
ignored at night, e.g. `"rooms":{"3":{"tooWarm":1.0},"1":{"ignore":true}}`
(sending `rooms` replaces all room settings). Change these in the web app
(below). The Pi has no battery-backed clock, so quiet night
only starts once NTP has synchronised the clock; until then the log says
"clock not synchronised". Everything else works without internet access. MyFan is run by ductbridge, as the original tablet did: switch it on in the app's options, then pick MyFan as the fan. If your original tablet did not offer MyFan, leave `my_fan` out of `features` in `/etc/ductbridge.conf` (before version 0.13 it was always offered, so an existing `features` line needs `my_fan` added to keep it). If the unit has no automatic fan of its own, set `auto_fan = false`: apps then cannot choose fan "auto" (ductbridge refuses it and sets a fan left on auto to low). ductbridge only knows this by itself for unit types seen on real systems (so far Samsung DVM, which has one); for anything else it assumes the unit has one, until an older box refuses auto fan (logged; then none until ductbridge restarts). If you know your unit type, a pull request adding it to `unit_has_auto_fan` in `src/features.rs` is welcome. ductbridge then sets low, medium or high from how far the open rooms are from their setpoints (the room furthest off gets priority), and logs each choice at debug level. Room weights (MyFan tuning in the web app or the companion app) cap the speed by which rooms are open: give a small bedroom a low weight and set the limits so that room alone never runs above low, while a big living room can still run on high. Optionally, rooms without a sensor count by their damper percent. Scenes can be added, edited, deleted and run from the app and are kept in the state file. ductbridge runs a scene's timer on its days and turns the unit off at its stop time, by the Pi's clock: like quiet night, only once NTP has synchronised it. Not supported: lights and "things".

### Web app

Open `http://<pi-address>:2025/ductbridge/` in a browser for what the phone
app cannot do: add and edit scenes (with their timers), MySleep$aver and
MyFan settings, and a status page.

The first visit asks you to choose a username and password. They are stored
on the Pi as a salted Argon2 hash in `/var/lib/ductbridge/web_auth.json`,
readable only by the service. **Open the page and set the login as soon as
the service runs:** until then, anyone who can reach port 2025 could set it
first. Logins last 30 days on each browser (a restart of the service logs
everyone out); 10 wrong passwords in 10 minutes block logins for 10 minutes.

Forgotten the password? Delete the file and restart; the next visit sets up
a new login:

```bash
sudo rm /var/lib/ductbridge/web_auth.json
```
```bash
sudo systemctl restart ductbridge
```

`web_auth = off` in `/etc/ductbridge.conf` removes the login altogether
(not recommended: anyone on the network can then change these settings;
the log warns at every start). The page is plain HTTP, so only use it on
your own network. The phone app and Home Assistant never log in: the
tablet API they use is open, as on the original tablet.

Temperature sensors: some models take their zone from DIP switches on the sensor and need no pairing. To replace one, set the new sensor's switches to the same zone as the old one; ductbridge plays no part. Each zone should have exactly one sensor set to it: two sensors on the same zone show as a sensor clash (`tempSensorClash`).

Sensors that are paired from the tablet instead cannot be paired from the phone app: its pairing screen gets a "not supported" reply (`setZoneSensor`). On a newer register box, try the web app's Sensors tab (experimental, see "Newer control boxes"); on an older XML box, or if that fails, keep the original tablet: to pair a sensor, stop the service, plug the tablet back in, pair it there, then unplug it and start the service again. The control box holds the pairing, so ductbridge should then show that zone's temperature: check that it does.

## 8. Verify on install day

`packaging/pitest.py` checks what can be checked from the Pi. On the Pi:

```bash
curl -fLO https://raw.githubusercontent.com/stevedowling/ductbridge/main/packaging/pitest.py
```

```bash
sudo python3 pitest.py
```

That only reads: the service, what the control box reports (unit, zones,
sensors, unit type, filter status) and the last 7 days of the log. With
`--active` it also changes the mode, fan, main setpoint and zones and
checks that the box reports each change back. It only runs with the unit
off and never turns the unit on or off; it refuses while MyAuto, climate
control, MySleep$aver or MyFan is on, and puts every setting back
afterwards. You can watch each change happen in the phone app. It ends
with the checks that need a person.

### Tested so far

Tested on an older XML control box (firmware 6.2), with ductbridge
active and the original tablet unplugged:

- Discovery and `getSystemData`: unit id, 8 zones with sensors, `unitType`
  25, `activationCodeStatus` `noCode`, filter status.
- With the unit off (test script, everything put back afterwards): modes
  cool, heat, vent and dry; fan low, medium, high and auto; the main
  setpoint; a zone's setpoint; opening a zone. Earlier: MyZone, zone
  percent and closing zones. Turning the unit on and off from the phone app.
- Fan 5 (MyFan) is refused by the box, so ductbridge runs MyFan itself.
- Both timers can be set at once (ductbridge's behaviour; whether the
  original tablet did the same is not known).
- Renaming the system and a zone from the official phone app (seemed to
  work; which request the app used was not checked in the log).
- Filter reset command: the box accepts `setSystemData?filterCleanWarning=0`
  (`<ack>1</ack>`) and refuses a made-up field (`<ack>0</ack>`); whether it
  clears an active warning is not known yet.

Not tested yet on a real box: scenes from the app (add, edit, run, timer,
stop time), MySleep$aver overnight, MyAuto with rooms both too hot and too
cold, climate control, filter reset with the warning on, fresh air (that
box has none), MyFan's speed choices, Home Assistant, and the app over the
VPN. Nothing has been tested on a newer (register) box.

### Still to check

These behaviours come from analysis of the app and the original tablet and
have not been confirmed on a real system. Each logs a line containing
"unverified" when it acts; check the journal and compare with the original
tablet where you can:

- Setting one on/off timer leaves the other one running.
- `setMySystem` is how the app renames the system.
- MyAuto, zones both too hot and too cold: it stays in its current mode.
- Quiet night starts when the unit is on and cooling inside the window.
- Quiet night end restores the settings and leaves the unit on/off as it is
  (the original may turn the unit off).
- Filter reset (untested): when the app shows the filter warning, reset it
  from the app, then check the log: `filter reset: the control box now
  reports the filter warning cleared` means it works; `still reports`
  means it does not (capture the original tablet resetting it instead).
  Register boxes get a register 01 write, older XML boxes
  `setSystemData?filterCleanWarning=0`.
- Damper limits (untested, installer setting): change one zone's min or
  max in the companion app (Settings → Zone balancing), then check the
  log: `damper limits: zone N now reports min A max B` means it works;
  `still reports` means it does not. Put it back afterwards if it was
  only a test.
- Sensor pairing on a newer box: see "Newer control boxes" below. Older
  XML boxes cannot pair sensors through ductbridge.
- With the VPN on and Wi-Fi off, the app still finds and controls the system.

### Newer control boxes (register protocol)

ductbridge's register transport has only run against the simulator. On a
box that answers `CAN2 in use` (not XML), check these first, ideally
before unplugging the original tablet:

1. Save the original tablet's `getSystemData` (remove names, `mid`, `rid`
   and anything personal) and compare `aircons.ac1.info` with
   ductbridge's: `unitType`, `activationCodeStatus`, `dbFWRevMajor` and
   `dbFWRevMinor` come from register 02.
2. Run `ductbridge-monitor` (listen-only, tablet connected) for a few
   minutes and find the register 02 record (`… reg 02`): byte 0 should be
   the unit type the tablet reports, byte 1 the activation status
   (0 = `noCode`, 1 = `codeEnabled`, 2 = `expired`; older documents had 1
   and 2 swapped), bytes 2–3 the firmware major and minor.
3. Then run ductbridge listen-only, then active, as in steps 4–6.
4. Sensor pairing (experimental, never run on a real box): in the web
   app's Sensors tab, press "Pair sensor" on a zone, then the pair button
   on the sensor. ductbridge waits up to 2 minutes for the box's
   register 12 pairing request and shows the sensor's id; "Attach sensor"
   sends `07 01 <unit> 12 <sensor id> <zone> 000000` (unit type 08 on
   RF/split boxes). It counts as paired once the zone reports a sensor
   and a temperature. Check the log lines starting `sensor pairing:`. If
   no request arrives, capture the original tablet pairing a sensor with
   `ductbridge-monitor` and compare the `reg 12` records. ductbridge
   never sends a zero sensor id (its meaning is unclear: pair by zone, or
   detach) and does not remove the sensor from other zones.

To capture, run the monitor from step 4 with the original tablet connected,
save its output, and do the action on the tablet:

```bash
sudo ductbridge-monitor /dev/serial/by-id/usb-XXXX | tee capture.log
```

The capture contains your unit's id: share it privately, not in a public
issue.

## 9. Use the app away from home

The Pi can be the way in from outside as well. With a VPN running on the Pi, a phone away from home reaches the Pi's port 2025 just as it does on your Wi-Fi. Air-conditioning control never depends on the VPN or the internet: if either is down, the system keeps working at home.

### VPN

Tailscale is the simplest: it needs no port forwarding on your router. It makes the Pi reachable at its usual home address and nothing else on your network. On the Pi, with the Pi's home address in place of `192.168.1.20`:

```bash
curl -fsSL https://tailscale.com/install.sh | sh
echo 'net.ipv4.ip_forward = 1' | sudo tee /etc/sysctl.d/99-tailscale.conf
sudo sysctl -p /etc/sysctl.d/99-tailscale.conf
sudo tailscale up --advertise-routes=192.168.1.20/32
```

Approve the route in the Tailscale admin console, and turn off key expiry for the Pi on its Machines page, or remote access stops without warning when the key expires. Then install Tailscale on each phone and sign in to the same account. The phone can now reach the Pi at its home address.

WireGuard on the Pi works too, but needs a UDP port forwarded on your router and a fixed public address or dynamic DNS.

Not yet known: whether the app finds the system over a VPN by itself, or only once it has seen it on your Wi-Fi. Open the app on your Wi-Fi first, then try it on mobile data with the VPN on.

### Cloudflare Access (companion app only)

The companion app in [`app/`](../app/README.md) can also reach ductbridge through a [Cloudflare Tunnel](https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/) protected by Cloudflare Access, with no VPN on the phone and no port forwarded on your router. The app sends a service token (`CF-Access-Client-Id` and `CF-Access-Client-Secret`) with every request over HTTPS. The official phone app and Home Assistant cannot send these headers, so for them use a VPN. You need a domain on Cloudflare.

1. In Cloudflare Zero Trust, create a tunnel and install `cloudflared` on the Pi with the command the dashboard shows.
2. Publish only the tablet API the app uses, not the web app or anything else on the Pi. In a locally managed tunnel's `config.yml` (a dashboard-managed tunnel has the same fields under its published application routes), with your own host name:

   ```yaml
   ingress:
     - hostname: aircon.example.com
       path: ^/(getSystemData|setAircon|runScene)$
       service: http://localhost:2025
     - service: http_status:404
   ```

   `path` is a regular expression; the last rule answers everything else with 404.

   `cloudflared` passes your host name on to ductbridge, which refuses names
   it does not know. Add it to `/etc/ductbridge.conf` and restart the service:
   `allowed_hosts = "aircon.example.com"` (see "Browsers and host names" in
   section 7). Without it the app's remote access fails with "Unexpected reply
   (HTTP 421)".
3. Create a service token (**Zero Trust** > **Access controls** > **Service credentials** > **Service Tokens**). Copy the Client ID and Client Secret: the secret is shown only once. Note its expiry.
4. Create a self-hosted application (**Access controls** > **Applications**) for `aircon.example.com` with a policy whose action is **Service Auth** and whose rule includes that service token. With the action set to Allow instead, Access asks for a login and the app gets a redirect, which it reports as a refused token.
5. Recommended: turn on **Strict service token authentication** (**Access controls** > **Access settings**; on by default for organizations created since October 2026). It applies to the whole organization: a bad token then gets 401/403 instead of a redirect to a login page, and only Service Auth policies let a token through.
6. In the app: Settings, Remote access (or "Away from home?" on first launch). Enter `aircon.example.com` and the two token values, then Test and save.

With both a home address and remote access set up, the app tries home first (3 s), falls back to Cloudflare, and checks home again every minute. A change that cannot reach home is resent through Cloudflare. The token is kept in the phone's keystore (Keychain on iOS, Android Keystore, the Secret Service on Linux, which needs GNOME Keyring or KWallet running). Revoke the token in Cloudflare if a phone is lost; removing remote access in the app only deletes the device's copy.

## Troubleshooting

- `no Ping from the control box yet`: wiring, A/B swapped, or wrong port.
- `Permission denied` opening the port: the service user needs the
  `dialout` group (the unit file adds it).
- `debug` log level prints every frame received and sent, and every HTTP
  request.
- `http: refused … (Host: …)` or a client getting HTTP 421: it uses a host name
  ductbridge does not know. Add the name to `allowed_hosts` (section 7,
  "Browsers and host names").
- `cannot listen on 0.0.0.0:2025`: another process has the port, or the
  address is wrong. The daemon exits and systemd restarts it.
