#!/usr/bin/env python3
"""ductbridge checks on the Pi (python3 standard library only).

  sudo python3 pitest.py           read-only: service, what the box reports,
                                   log scan
  sudo python3 pitest.py --active  also changes mode, fan, setpoints and zones
                                   and checks the box reports each change back

--active only runs with the unit off and never turns it on or off. It
refuses while MyAuto, climate control, MySleep$aver or MyFan is on (they
change these settings themselves), and puts every setting back afterwards,
also when a step fails. Each change shows in the phone app as it happens.
"""
import json, subprocess, sys, time, urllib.parse, urllib.request

BASE = "http://127.0.0.1:2025"
ACTIVE = "--active" in sys.argv
results = []


def ok(name, cond, detail=""):
    results.append((name, bool(cond), detail))
    print(("PASS " if cond else "FAIL ") + name + (f"  ({detail})" if detail else ""))
    return cond


def note(text):
    print("     " + text)


def get(path, timeout=10):
    try:
        with urllib.request.urlopen(BASE + path, timeout=timeout) as r:
            return r.status, json.loads(r.read() or b"null")
    except urllib.error.HTTPError as e:
        return e.code, None
    except Exception as e:
        return 0, str(e)


def sh(cmd):
    return subprocess.run(cmd, shell=True, capture_output=True, text=True).stdout


def system():
    s, d = get("/getSystemData")
    return d if s == 200 else None


def set_aircon(body):
    q = urllib.parse.quote(json.dumps({"ac1": body}, separators=(",", ":")))
    return get("/setAircon?json=" + q)[1] or {}


def wait_for(check, secs=25):
    end = time.time() + secs
    while time.time() < end:
        d = system()
        if d and check(d["aircons"]["ac1"]):
            return True
        time.sleep(1)
    return False


# ---------------------------------------------------------------- read-only
print("== Service")
ok("service active", sh("systemctl is-active ductbridge").strip() == "active")
note(sh("/usr/local/bin/ductbridge --version").strip())

print("== API")
s, d = get("/getSystemData")
if not ok("getSystemData answers 200", s == 200, f"HTTP {s}"):
    sys.exit("ductbridge is not serving data yet; check: journalctl -u ductbridge -n 50")
ac = d["aircons"]["ac1"]
info, zones = ac["info"], ac["zones"]
ok("unit id present", len(info.get("uid", "")) == 5)
ok("system name/mid/myAppRev present", all(d["system"].get(k) for k in ("name", "myAppRev")) and "mid" in d["system"])
ok("unitType reported (needed for Dry and MyFan in the app)", "unitType" in info, str(info.get("unitType")))
note(f"activationCodeStatus {info.get('activationCodeStatus')}, filterCleanStatus {info.get('filterCleanStatus')}")
note(f"unit {info['state']}, mode {info['mode']}, fan {info['fan']}, set {info['setTemp']}, myZone {info.get('myZone')}")
ok("zones reported", len(zones) == info.get("noOfZones", len(zones)), f"{len(zones)} zones")
for k, z in sorted(zones.items()):
    kind = f"sensor {z.get('measuredTemp')} °C, set {z.get('setTemp')}" if z.get("type") else f"{z.get('value')} %"
    note(f"{k} {z.get('name')}: {z.get('state')}, {kind}")
s, a = get("/ductbridge/auth")
note(f"web app login: {a.get('auth') if isinstance(a, dict) else s}")

print("== Log (last 7 days)")
log = sh("journalctl -u ductbridge --since '7 days ago' --no-pager -o cat")
unverified = sorted({l.split("  ")[-1][:140] for l in log.splitlines() if "unverified" in l})
refused = [l for l in log.splitlines() if "refused" in l]
note(f"{len(unverified)} distinct 'unverified' lines (features that acted; check each did the right thing):")
for l in unverified[-15:]:
    note("  " + l)
note(f"{len(refused)} 'refused' lines" + (": last: " + refused[-1][:140] if refused else ""))
ok("no 'invalid record' lines", "invalid record" not in log)

# ---------------------------------------------------------------- active
if ACTIVE:
    print("== Controls (unit stays off; everything is put back)")
    if info["state"] != "off":
        sys.exit("The unit is on. Turn it off first (the active tests never turn it on).")
    busy = [k for k in ("myAutoModeEnabled", "quietNightModeIsRunning", "climateControlModeEnabled") if info.get(k)]
    if busy or info["fan"] == "autoAA":
        sys.exit("Switch off " + ", ".join(busy + (["MyFan"] if info["fan"] == "autoAA" else [])) + " first: they change these settings themselves.")
    saved_info = {k: info[k] for k in ("mode", "fan", "setTemp", "myZone") if k in info}
    # Sensor zones: the box moves the damper itself, so only state and setpoint.
    saved_zones = {k: {f: z[f] for f in (("state", "setTemp") if z.get("type") else ("state", "value")) if f in z} for k, z in zones.items()}
    try:
        t = info["setTemp"] + (1 if info["setTemp"] < 30 else -1)
        set_aircon({"info": {"setTemp": t}})
        ok(f"setpoint {t}", wait_for(lambda a: a["info"]["setTemp"] == t))
        for fan in ("low", "medium", "high", "auto"):
            r = set_aircon({"info": {"fan": fan}})
            good = r.get("ack") and wait_for(lambda a, f=fan: a["info"]["fan"] == f)
            if not good and fan == "auto" and "refused auto fan" in sh("journalctl -u ductbridge --since '-2 min' --no-pager -o cat"):
                note("fan auto: the box refused it; ductbridge uses high instead (expected on some boxes)")
                continue
            ok(f"fan {fan}", good, r.get("reason", ""))
        for mode in ("cool", "heat", "vent", "dry"):
            r = set_aircon({"info": {"mode": mode}})
            ok(f"mode {mode} (spec command, first real use)", r.get("ack") and wait_for(lambda a, m=mode: a["info"]["mode"] == m), r.get("reason", ""))
        plain = [k for k, z in sorted(zones.items()) if not z.get("type")]
        if plain:
            k = plain[0]
            v = 50 if zones[k]["value"] != 50 else 60
            set_aircon({"zones": {k: {"state": "open", "value": v}}})
            ok(f"{k} open {v} %", wait_for(lambda a: a["zones"][k]["state"] == "open" and a["zones"][k]["value"] == v))
        sensor = [k for k, z in sorted(zones.items()) if z.get("type")]
        if sensor:
            k = sensor[0]
            st = zones[k]["setTemp"] + (1 if zones[k]["setTemp"] < 30 else -1)
            set_aircon({"zones": {k: {"setTemp": st}}})
            ok(f"{k} setpoint {st}", wait_for(lambda a: a["zones"][k]["setTemp"] == st))
        any_zone = sorted(zones)[0]
        other = "close" if zones[any_zone]["state"] == "open" else "open"
        set_aircon({"zones": {any_zone: {"state": other}}})
        ok(f"{any_zone} {other}", wait_for(lambda a: a["zones"][any_zone]["state"] == other))
        set_aircon({"info": {"countDownToOn": 600}})
        set_aircon({"info": {"countDownToOff": 600}})
        ok("setting one timer leaves the other (ductbridge's behaviour)",
           wait_for(lambda a: a["info"]["countDownToOn"] > 0 and a["info"]["countDownToOff"] > 0, 5))
    finally:
        print("== Putting settings back")
        set_aircon({"info": {"countDownToOn": 0, "countDownToOff": 0}})
        r = set_aircon({"info": saved_info, "zones": saved_zones})
        ok("restore accepted", r.get("ack"), r.get("reason", ""))
        ok("restored", wait_for(lambda a: all(a["info"].get(k) == v for k, v in saved_info.items())
                                and all(a["zones"][z].get(f) == v for z, fs in saved_zones.items() for f, v in fs.items())))

print("== Still needs a person")
for t in (
    "Phone app: rename the system; check it sticks (/setMySystem).",
    "Phone app: add, edit and run a scene; a scene timer and stop time.",
    "Filter reset: when the app shows the filter warning, reset it, then: journalctl -u ductbridge | grep 'filter reset'",
    "MySleep$aver overnight: starts once rooms are cool, resumes cooling when too warm, ends at the window's end.",
    "MyAuto with some rooms too hot and others too cold.",
    "MyFan speeds: compare the logged demands with how the rooms feel.",
):
    note("- " + t)
failed = [n for n, c, _ in results if not c]
print(f"\n{len(results) - len(failed)} passed, {len(failed)} failed" + (": " + ", ".join(failed) if failed else ""))
