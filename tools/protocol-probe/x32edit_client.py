#!/usr/bin/env python3
"""Replays the X32-Edit 4.4.1 connect sequence (as reverse-engineered in docs/research/protocol.md) against an X32
or a simulator and checks the replies X32-Edit depends on. stdlib only.

  python3 tools/protocol-probe/x32edit_client.py [--host 127.0.0.1] [--port 10023] [--seconds 6] [--sync N]

Checks:
  /xinfo reply ,ssss with firmware >= 4.05 (X32-Edit's "Incompatible Mixer Firmware!" test)
  hidden/states blob is exactly 204 bytes (X32-Edit ignores it otherwise -> "Lost connection!" after 10 s)
  hidden/prefs blob carries 15 values, hidden/solo 80 values
  meters/0,16,5,2,6 blobs have the documented float counts
  --sync N: sends N '/node ,s <path>' requests stop-and-wait (like Mixer -> PC sync) and checks each reply prefix
  --nodes FILE: full Mixer -> PC sync of every node path in FILE (one per line, no leading '/'), stop-and-wait with
    X32-Edit's 500 ms re-send; --dump FILE writes each reply text (one per line) for the caller to compare
"""
import argparse
import os
import socket
import struct
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from fake_x32 import METER_WORDS, osc_msg, osc_parse  # noqa: E402

STATES = ["/-stat/tape/state", "/-usb/path", "/-usb/title", "/-stat/tape/etime", "/-stat/tape/rtime",
          "/-stat/aes50/state", "/-stat/aes50/A", "/-stat/aes50/B", "/-show/prepos/current", "/-stat/usbmounted",
          "/-usb/dir/dirpos", "/-usb/dir/maxpos", "/-stat/xcardtype", "/-stat/xcardsync", "/-stat/rtasource",
          "/-stat/talk/A", "/-stat/talk/B", "/-stat/osc/on", "/-stat/keysolo", "/-stat/urec/state",
          "/-stat/urec/etime", "/-stat/urec/rtime"]
PREFS = ["/-prefs/clockrate", "/-prefs/clocksource", "/-prefs/scene_advance", "/-prefs/safe_masterlevels",
         "/-prefs/clockmode", "/-prefs/show_control", "/-prefs/haflags", "/-prefs/hardmute", "/-prefs/dcamute",
         "/-prefs/invertmutes", "/-prefs/remote/ioenable", "/-prefs/rta/source", "/-prefs/rta/pos",
         "/-prefs/rta/det", "/-prefs/rta/options"]
SYNC_NODES = ["config/chlink", "config/mute", "ch/01/config", "ch/01/eq/1", "ch/01/mix/01", "bus/01/config",
              "main/st/mix", "fx/1/par", "headamp/000", "-prefs", "-stat"]


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--host", default="127.0.0.1")
    p.add_argument("--port", type=int, default=10023)
    p.add_argument("--seconds", type=float, default=6)
    p.add_argument("--sync", type=int, default=len(SYNC_NODES))
    p.add_argument("--nodes", help="file of node paths for a full Mixer -> PC sync (replaces the built-in list)")
    p.add_argument("--dump", help="write the /node reply texts here")
    a = p.parse_args()
    dst = (a.host, a.port)
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.settimeout(0.5)
    fails = []

    def rx_until(pred, timeout=1.0):
        end = time.time() + timeout
        while time.time() < end:
            try:
                d, _ = s.recvfrom(65535)
            except socket.timeout:
                continue
            m = osc_parse(d)
            if pred(m):
                return m
        return None

    s.sendto(osc_msg("/xinfo"), dst)
    m = rx_until(lambda m: m[0] == "/xinfo")
    if not m or m[1] != "ssss":
        print("FAIL no /xinfo ,ssss reply"); return 1
    ip, name, model, fw = m[2]
    print(f"/xinfo: ip={ip} name={name} model={model} fw={fw}")
    if not (fw[:1] >= "4" and (fw[2:3] > "0" or fw[3:4] >= "5")):
        fails.append(f"firmware {fw!r} would be rejected by X32-Edit 4.4.1")

    # connect sequence (ConnectPage::checkAndConnectDevice)
    s.sendto(osc_msg("/formatsubscribe", "s" + "s" * len(STATES) + "iii", "hidden/states", *STATES, 0, 0, 4), dst)
    s.sendto(osc_msg("/formatsubscribe", "ssiii", "hidden/solo", "/-stat/solosw/**", 1, 80, 20), dst)
    s.sendto(osc_msg("/formatsubscribe", "s" + "s" * len(PREFS) + "iii", "hidden/prefs", *PREFS, 0, 0, 10), dst)
    s.sendto(osc_msg("/-action/setclock", "s", time.strftime("%Y%m%d%H%M%S")), dst)
    s.sendto(osc_msg("/showdump"), dst)
    for i in (0, 16, 5, 2, 6):
        ab = (3, 0) if i == 5 else (0, 0)
        s.sendto(osc_msg("/batchsubscribe", "ssiii", f"meters/{i}", f"/meters/{i}", ab[0], ab[1], 1), dst)

    # Mixer -> PC sync: stop-and-wait /node; X32-Edit re-sends the same request every 500 ms until a reply whose text
    # starts with "/<path>" arrives (protocol.md 5.3)
    if a.nodes:
        with open(a.nodes) as f:
            nodes = [l.strip() for l in f if l.strip()]
    else:
        nodes = SYNC_NODES[:a.sync]
    replies, retries, t0 = [], 0, time.time()
    for path in nodes:
        m = None
        for attempt in range(6):
            s.sendto(osc_msg("/node", "s", path), dst)
            m = rx_until(lambda m, p=path: m[0] == "node" and m[1] == "s" and m[2][0].startswith("/" + p), 0.5)
            if m:
                break
            retries += 1
        if not m:
            fails.append(f"/node {path}: no matching reply after 6 tries")
            continue
        replies.append(m[2][0])
        if not a.nodes:
            print(f"node {m[2][0].rstrip()[:100]}")
    print(f"sync: {len(replies)}/{len(nodes)} nodes answered, {retries} re-sends, {time.time() - t0:.2f} s")
    if a.dump:
        with open(a.dump, "w") as f:
            f.writelines(r if r.endswith("\n") else r + "\n" for r in replies)

    seen = {}
    end = time.time() + a.seconds
    last_keep = 0
    while time.time() < end:
        if time.time() - last_keep > 2.0:
            s.sendto(osc_msg("/xremote"), dst)
            for alias in ("hidden/states", "hidden/solo", "hidden/prefs", "meters/0", "meters/16", "meters/5",
                          "meters/2", "meters/6"):
                s.sendto(osc_msg("/renew", "s", alias), dst)
            last_keep = time.time()
        try:
            d, _ = s.recvfrom(65535)
        except socket.timeout:
            continue
        addr, tags, args = osc_parse(d)
        if tags == "b":
            seen.setdefault(addr, []).append(len(args[0]))
    for addr, sizes in sorted(seen.items()):
        print(f"{addr:15s} {len(sizes):4d} blobs, size(s) {sorted(set(sizes))}")
    exp = {"hidden/states": 204, "hidden/solo": 4 + 80 * 4, "hidden/prefs": 4 + 15 * 4}
    exp.update({f"meters/{i}": 4 + 4 * METER_WORDS[i] for i in (0, 16, 5, 2, 6)})
    for k, v in exp.items():
        if k not in seen:
            fails.append(f"{k}: no blobs received")
        elif set(seen[k]) != {v}:
            fails.append(f"{k}: blob size {sorted(set(seen[k]))}, expected {v}")
    if "hidden/states" in seen and a.seconds > 0:
        rate = len(seen["hidden/states"]) / a.seconds
        print(f"hidden/states rate {rate:.1f}/s (X32-Edit asks tf=4: ~5/s; it needs at least one per 10 s)")
    for f in fails:
        print("FAIL", f)
    print("OK" if not fails else f"{len(fails)} failure(s)")
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
