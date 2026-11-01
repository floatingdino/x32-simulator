#!/usr/bin/env python3
"""Fake Behringer X32 (OSC over UDP 10023) used to observe what X32-Edit does (X002). stdlib only, no root.

What it does
- Binds UDP <bind>:10023 (default 0.0.0.0, so it also receives X32-Edit's broadcast /xinfo probes) and logs every
  datagram decoded as OSC (address, type tags, args; blobs as hex) with a timestamp and the peer ip:port.
- Answers enough of the protocol for X32-Edit to connect:
    /info /xinfo /status          identity (see --ip/--name/--model/--fw)
    /xremote                      registers the peer for 10 s of change echoes
    /node ,s <path>               answered from a scene file (default fixtures/Rivers.scn) plus the built-in
                                  /-prefs, /-stat, /-show... defaults below; misses are logged as MISS
    / ,s "<path> <values>"        stored in the node table and echoed back to the sender
    <path> ,<args>  (set)         stored; echoed to the other /xremote clients (like the console)
    <path>          (get)         answered if the value is known from an earlier set, else logged as MISS
    /meters ,s[iii]               zero-valued meter blobs every 50 ms * tf for 10 s
    /batchsubscribe ,ssiii        same, under the alias name
    /formatsubscribe ,ss..iii     zero-valued int blob, under the alias name
    /subscribe ,s[i]              periodic get reply of one path for 10 s
    /renew [,s alias]             extends the named (or all) subscriptions of that peer by 10 s
    /unsubscribe [,s alias]       stops the named (or all) subscriptions of that peer
    /showdump                     a single /-show/showfile/show line
    /copy /load /save /add /delete /rename   ',si <type> 1' success status
- Prints a summary of every distinct address seen (count, type tags) on exit (Ctrl-C or --seconds).

Usage
  python3 tools/protocol-probe/fake_x32.py --seconds 120 | tee tools/protocol-probe/captures/session.log
  options: --bind 0.0.0.0 --port 10023 --ip <advertised ip> --name X32-SIM --model X32 --fw 4.06
           --scene fixtures/Rivers.scn --log-meters (log every outgoing meter/subscription packet)
           --no-meters (do not stream meters at all)
"""
import argparse
import os
import select
import socket
import struct
import sys
import time

T0 = time.time()
# socket.IP_RECVDSTADDR is missing from some Python builds; the BSD/macOS value is 7.
IP_RECVDSTADDR = getattr(socket, "IP_RECVDSTADDR", 7 if sys.platform == "darwin" else None)
REPO = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))

# /meters/N blob sizes in 32-bit words (Maillot "Unofficial X32/M32 OSC Remote Protocol" FW4.02 p.17-19 and his X32.c
# emulator). /meters/15 and /16 carry packed int16 pairs; the word count is what goes in the blob header.
METER_WORDS = {0: 70, 1: 96, 2: 49, 3: 22, 4: 82, 5: 27, 6: 4, 7: 16, 8: 6, 9: 32, 10: 32, 11: 5, 12: 4,
               13: 48, 14: 80, 15: 50, 16: 48}

# Nodes that are not part of a .scn file but which X32-Edit asks for. Values follow Maillot's X32 emulator
# (X32PrefStat.h / X32Show.h) and console factory defaults where known; anything X32-Edit asks for that is
# neither here nor in the scene shows up as MISS in the log.
EXTRA_NODES = {
    "/-prefs": '"Sim" 50 50 50 50 ON 48K INT OFF OFF OFF OFF OFF ON OFF CUES 24h OFF OFF NORM "{name}" OFF OFF',
    "/-prefs/remote": "ON MIDI OFF",
    "/-prefs/rta": "OFF 0.0 OFF RTA 0.25 OFF %000000 PRE 0 BOT",
    "/-stat": "0 0 OFF OFF OFF OFF 0 OFF 0 0 0 0 0 0 0",
    "/-stat/tape": "STOP 0 0",
    "/-stat/osc": "OFF",
    "/-stat/aes50": "OFF %000000 %000000",
    "/-stat/urec": "IDLE 0 0",
    "/-show": "",
    "/-show/prepos": "0",
    "/-show/showfile/show": '"{show}" 0 0 0 0 0 0 0 0 0 0 "{fw}"',
}


# Leaves that are strings inside /formatsubscribe blobs (X32-Edit's hidden/states parser, see protocol.md).
STRING_LEAVES = {"/-usb/path", "/-usb/title", "/-stat/aes50/A", "/-stat/aes50/B"}


def ts() -> str:
    return f"[{time.time() - T0:8.3f}s]"


def pad4(b: bytes) -> bytes:
    return b + b"\x00" * ((4 - len(b) % 4) % 4)


def osc_str(s) -> bytes:
    if isinstance(s, str):
        s = s.encode("utf-8", "replace")
    return pad4(s + b"\x00")


def osc_msg(addr: str, tags: str = "", *args) -> bytes:
    out = bytearray(osc_str(addr))
    out += osc_str("," + tags)
    for t, a in zip(tags, args):
        if t == "i":
            out += struct.pack(">i", a)
        elif t == "f":
            out += struct.pack(">f", a)
        elif t == "s":
            out += osc_str(a)
        elif t == "b":
            out += struct.pack(">i", len(a)) + pad4(a)
    return bytes(out)


def read_str(data: bytes, off: int):
    end = data.find(b"\x00", off)
    if end < 0:
        end = len(data)
    s = data[off:end].decode("utf-8", "replace")
    return s, (end + 4) & ~3


def osc_parse(data: bytes):
    """Return (address, tags or None, args list). Tolerates a missing type tag string (X32 accepts that too)."""
    addr, off = read_str(data, 0)
    if off >= len(data) or data[off:off + 1] != b",":
        return addr, None, []
    tags, off = read_str(data, off)
    tags = tags[1:]
    args = []
    for t in tags:
        if t == "i":
            args.append(struct.unpack_from(">i", data, off)[0]); off += 4
        elif t == "f":
            args.append(struct.unpack_from(">f", data, off)[0]); off += 4
        elif t == "s":
            s, off = read_str(data, off); args.append(s)
        elif t == "b":
            n = struct.unpack_from(">i", data, off)[0]; off += 4
            args.append(data[off:off + n]); off += (n + 3) & ~3
        else:
            args.append(f"<tag {t}?>")
    return addr, tags, args


def fmt_args(tags, args) -> str:
    if tags is None:
        return "(no type tags)"
    parts = []
    for t, a in zip(tags, args):
        if t == "s":
            parts.append(repr(a))
        elif t == "f":
            parts.append(f"{a:.6g}f")
        elif t == "b":
            parts.append(f"blob[{len(a)}]={a[:48].hex()}{'...' if len(a) > 48 else ''}")
        else:
            parts.append(str(a))
    return f",{tags} " + " ".join(parts)


def load_scene(path: str) -> dict:
    nodes = {}
    if not path or not os.path.exists(path):
        return nodes
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            line = line.rstrip("\r\n").rstrip()
            if not line.startswith("/"):
                continue
            key, _, rest = line.partition(" ")
            nodes[key] = rest
    return nodes


def local_ip() -> str:
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        s.connect(("10.255.255.255", 1))
        return s.getsockname()[0]
    except OSError:
        return "127.0.0.1"
    finally:
        s.close()


class Sub:
    """A periodic stream (meters, batch/format subscription, subscribe) for one peer."""

    def __init__(self, peer, name, kind, payload_fn, tf):
        self.peer, self.name, self.kind, self.payload_fn = peer, name, kind, payload_fn
        tf = tf if 1 <= tf <= 99 else 1
        self.interval = 0.05 * tf
        self.expires = time.time() + 10.0
        self.next = time.time()
        self.sent = 0


class FakeX32:
    def __init__(self, a):
        self.a = a
        self.ip = a.ip or local_ip()
        self.nodes = load_scene(a.scene)
        self.show = os.path.splitext(os.path.basename(a.scene))[0] if a.scene else "Show"
        for k, v in EXTRA_NODES.items():
            self.nodes.setdefault(k, v.format(name=a.name, show=self.show, fw=a.fw))
        self.leaf = {}  # path -> (tags, args) from earlier sets
        self.xremote = {}  # peer -> expiry
        self.subs = []
        self.seen = {}  # address -> [count, set(tags)]
        self.misses = {}
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        if hasattr(socket, "SO_REUSEPORT"):
            self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
        self.sock.bind((a.bind, a.port))
        self.last_dst = {}
        self.dst_opt = None
        for opt in (IP_RECVDSTADDR, getattr(socket, "IP_PKTINFO", None)):
            if opt is None or not hasattr(self.sock, "recvmsg"):
                continue
            try:
                self.sock.setsockopt(socket.IPPROTO_IP, opt, 1)
                self.dst_opt = opt
                break
            except OSError:
                pass
        print(f"{ts()} fake X32 listening on {a.bind}:{a.port}, advertising ip={self.ip} name={a.name} "
              f"model={a.model} fw={a.fw}; {len(self.nodes)} nodes loaded from {a.scene}", flush=True)

    # ---- output -------------------------------------------------------------------------------------------
    def send(self, peer, pkt: bytes, quiet=False):
        self.sock.sendto(pkt, peer)
        if not quiet:
            addr, tags, args = osc_parse(pkt)
            print(f"{ts()}   -> {peer[0]}:{peer[1]} {addr} {fmt_args(tags, args)}", flush=True)

    def miss(self, what):
        self.misses[what] = self.misses.get(what, 0) + 1
        print(f"{ts()}   MISS {what}", flush=True)

    # ---- handlers -----------------------------------------------------------------------------------------
    def handle(self, data: bytes, peer):
        addr, tags, args = osc_parse(data)
        rec = self.seen.setdefault(addr if not addr.startswith("/meters/") else addr, [0, set()])
        rec[0] += 1
        rec[1].add(tags if tags is not None else "-")
        quiet = addr in ("/xremote", "/renew") and self.seen[addr][0] > 3 and not self.a.log_renew
        if not quiet:
            print(f"{ts()} <- {peer[0]}:{peer[1]} len={len(data)} {addr} {fmt_args(tags, args)}", flush=True)
        tags = tags or ""
        now = time.time()
        if addr == "/xinfo":
            self.send(peer, osc_msg("/xinfo", "ssss", self.ip, self.a.name, self.a.model, self.a.fw))
        elif addr == "/info":
            self.send(peer, osc_msg("/info", "ssss", "V2.07", "osc-server", self.a.model, self.a.fw))
        elif addr == "/status":
            self.send(peer, osc_msg("/status", "sss", "active", self.ip, self.a.name))
        elif addr == "/xremote":
            self.xremote[peer] = now + 10.0
        elif addr == "/node" and tags.startswith("s"):
            self.node_get(peer, args[0])
        elif addr == "/" and tags.startswith("s"):
            line = args[0].strip()
            key, _, rest = line.partition(" ")
            if not key.startswith("/"):
                key = "/" + key
            self.nodes[key] = rest
            self.send(peer, data)  # the console echoes '/' commands back to the sender
        elif addr == "/meters" and tags.startswith("s"):
            self.start_meters(peer, args[0], args[0], args[1:], tags[1:])
        elif addr == "/batchsubscribe" and tags.startswith("ss"):
            self.start_meters(peer, args[0], args[1], args[2:], tags[2:])
        elif addr == "/formatsubscribe" and tags.startswith("ss"):
            self.start_format(peer, args, tags)
        elif addr == "/subscribe" and tags.startswith("s"):
            path = args[0]
            tf = args[1] if len(args) > 1 and tags[1:2] == "i" else 0
            self.add_sub(Sub(peer, path, "subscribe", lambda p=path: self.get_reply(p), tf))
        elif addr == "/renew":
            name = args[0] if tags.startswith("s") else None
            n = 0
            for s in self.subs:
                if s.peer == peer and (name is None or s.name == name or s.name.lstrip("/") == name.lstrip("/")):
                    s.expires = now + 10.0
                    n += 1
            if n == 0 and not quiet:
                print(f"{ts()}   (renew matched no active subscription)", flush=True)
        elif addr == "/unsubscribe":
            name = args[0] if tags.startswith("s") else None
            self.subs = [s for s in self.subs if not (s.peer == peer and (name is None or s.name == name))]
            if name is None:
                self.xremote.pop(peer, None)
        elif addr == "/showdump":
            self.send(peer, osc_msg("node", "s", f'/-show/showfile/show "{self.show}" 0 0 0 0 0 0 0 0 0 0 "{self.a.fw}"\n'))
        elif addr in ("/copy", "/load", "/save", "/add", "/delete", "/rename"):
            kind = args[0] if tags.startswith("s") else ""
            self.send(peer, osc_msg(addr, "si", kind, 1))
        elif tags:  # set
            self.leaf[addr] = (tags, args)
            for p, exp in self.xremote.items():
                if p != peer and exp > now:
                    self.send(p, data)
        else:  # get
            reply = self.get_reply(addr)
            if reply is not None:
                self.send(peer, reply)
            else:
                self.miss(f"get {addr}")

    def get_reply(self, path):
        if path in self.leaf:
            t, a = self.leaf[path]
            return osc_msg(path, t, *a)
        return None

    def node_get(self, peer, req: str):
        key = req if req.startswith("/") else "/" + req
        key = key.rstrip("/")
        if key in self.nodes:
            rest = self.nodes[key]
            self.send(peer, osc_msg("node", "s", f"{key} {rest}\n" if rest else f"{key}\n"))
        else:
            # X32-Edit sends /node stop-and-wait and re-sends every 500 ms until a reply whose text starts with
            # "/<path>" arrives, so always answer (an empty node) to keep a sync from stalling.
            self.miss(f"node {req}")
            self.send(peer, osc_msg("node", "s", f"{key}\n"))

    def add_sub(self, sub):
        self.subs = [s for s in self.subs if not (s.peer == sub.peer and s.name == sub.name)]
        self.subs.append(sub)
        print(f"{ts()}   + {sub.kind} '{sub.name}' every {sub.interval * 1000:.0f} ms for 10 s", flush=True)

    def start_meters(self, peer, name, meter, iargs, itags):
        try:
            n = int(meter.rstrip("/").rsplit("/", 1)[1])
            words = METER_WORDS[n]
        except (ValueError, KeyError, IndexError):
            self.miss(f"meters {meter}")
            return
        ints = [a for t, a in zip(itags, iargs) if t == "i"]
        # /meters ,s meters/N [a [b]] [tf]: tf is the last int when present beyond the meter's own arguments
        nparams = {5: 2, 6: 1}.get(n, 0)
        if name == meter:  # /meters form
            tf = ints[nparams] if len(ints) > nparams else 1
        else:  # /batchsubscribe alias meter a b tf
            tf = ints[2] if len(ints) > 2 else 1
        if self.a.no_meters:
            return
        blob = struct.pack("<i", words) + b"\x00" * (4 * words)
        pkt = osc_msg(name, "b", blob)
        self.add_sub(Sub(peer, name, f"meters/{n}", lambda p=pkt: p, tf))

    def start_format(self, peer, args, tags):
        name = args[0]
        paths = [a for t, a in zip(tags[1:], args[1:]) if t == "s"]
        ints = [a for t, a in zip(tags[1:], args[1:]) if t == "i"]
        i0, i1, tf = (ints + [0, 0, 1])[:3]
        body = b""
        for p in paths:
            n = (abs(i1 - i0) + 1) if "*" in p else 1
            # string-valued leaves travel as 32-byte NUL-padded fields, everything else as one LE int/float
            # (X32-Edit 4.4.1 rejects hidden/states unless the blob is exactly 204 bytes, see protocol.md)
            body += (b"\x00" * 32 if p in STRING_LEAVES or p.endswith("/name") else b"\x00" * 4) * n
        blob = struct.pack("<i", len(body) + 4) + body
        pkt = osc_msg(name, "b", blob)
        self.add_sub(Sub(peer, name, "formatsubscribe", lambda p=pkt: p, tf))

    # ---- loop ---------------------------------------------------------------------------------------------
    def tick(self):
        now = time.time()
        alive = []
        for s in self.subs:
            if now > s.expires:
                print(f"{ts()}   - {s.kind} '{s.name}' expired after {s.sent} packets", flush=True)
                continue
            alive.append(s)
            if now >= s.next:
                pkt = s.payload_fn()
                if pkt is not None:
                    self.send(s.peer, pkt, quiet=not self.a.log_meters)
                s.sent += 1
                s.next = max(s.next + s.interval, now)
        self.subs = alive

    def recv(self):
        """recvfrom plus the datagram's destination address (IP_RECVDSTADDR on macOS/BSD, IP_PKTINFO on Linux)."""
        if self.dst_opt is None:
            data, peer = self.sock.recvfrom(65535)
            return data, peer, None
        data, anc, _flags, peer = self.sock.recvmsg(65535, 256)
        dst = None
        for level, typ, cdata in anc:
            if level == socket.IPPROTO_IP and typ == self.dst_opt:
                raw = cdata[:4] if typ == IP_RECVDSTADDR else cdata[8:12]
                dst = socket.inet_ntoa(raw)
        return data, peer, dst

    def run(self, seconds):
        end = T0 + seconds if seconds else None
        try:
            while end is None or time.time() < end:
                r, _, _ = select.select([self.sock], [], [], 0.005)
                if r:
                    data, peer, dst = self.recv()
                    if dst and dst != self.last_dst.get(peer):
                        # log the destination address once per peer/destination change (unicast vs broadcast)
                        print(f"{ts()} (datagrams from {peer[0]}:{peer[1]} now addressed to {dst})", flush=True)
                        self.last_dst[peer] = dst
                    try:
                        self.handle(data, peer)
                    except Exception as e:  # keep running: this is a probe
                        print(f"{ts()}   ERROR handling {data[:64]!r}: {e!r}", flush=True)
                self.tick()
        except KeyboardInterrupt:
            pass
        self.summary()

    def summary(self):
        print(f"\n{ts()} ==== summary: distinct addresses received ====")
        for addr, (n, tg) in sorted(self.seen.items()):
            print(f"  {n:6d}  {addr}  tags={sorted(tg)}")
        if self.misses:
            print(f"==== {len(self.misses)} unanswered requests ====")
            for w, n in sorted(self.misses.items()):
                print(f"  {n:6d}  {w}")
        sys.stdout.flush()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--bind", default="0.0.0.0")
    p.add_argument("--port", type=int, default=10023)
    p.add_argument("--ip", default=None, help="IP reported in /xinfo and /status (default: primary interface)")
    p.add_argument("--name", default="X32-SIM")
    p.add_argument("--model", default="X32")
    p.add_argument("--fw", default="4.06")
    p.add_argument("--scene", default=os.path.join(REPO, "fixtures", "Rivers.scn"))
    p.add_argument("--seconds", type=float, default=0)
    p.add_argument("--log-meters", action="store_true")
    p.add_argument("--log-renew", action="store_true", help="log every /xremote and /renew (default: first 3)")
    p.add_argument("--no-meters", action="store_true")
    FakeX32(p.parse_args()).run(p.parse_args().seconds)


if __name__ == "__main__":
    main()
