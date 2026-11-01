"""Read X32-Edit's in-memory parameter tree (Croot) through the Unicorn harness.

X32-Edit 4.4.1 contains the console's own parameter model: `Croot::Croot()` builds every node
(`Cnode`) and parameter (`Cparam`, 0x70 bytes) of the X32, and `Cnode::getAllParams()` is the
routine that writes the `.scn` text. We run only those functions (and `Cparam::getString`,
`Cfxunit::update`) inside the emulator; nothing is executed natively.

Object layout (arm64, reverse-engineered from the inlined constructors, e.g. Cchdelay::Cchdelay):

    +0x00 vptr               +0x08 next sibling (circular: last points to the parent)
    +0x10 first child (self if none)                +0x18 parent
    +0x20 kind: node class id (<0xc0) or param kind (0xc1..0xc7)
    +0x24 index within its block (fx par: slot*256 + n)
    +0x38 name (path component)                     +0x40 full path (after createPath)
    +0x48 path length
    Cparam only:
    +0x4c int min   +0x50 int max (= steps for float kinds)   +0x54 f0   +0x58 f1
    +0x5c current int value   +0x60 printf-like format, or enum table (char*[]) for kind 0xc2
    +0x68 dirty byte          +0x6c unit index (0 none, 1 ms, 2 s, 3 Hz, 4 dB, 5 %, 6 ft, 7 m, 8 kHz)

Param kinds: 0xc1 int, 0xc2 enum, 0xc3 linear float, 0xc4 log float, 0xc5 string, 0xc6 fader
(1024-step dB taper), 0xc7 level (161-step dB taper). OSC (Cparam::getOscMessage): 0xc1/0xc2 send
`,i` with the raw int; 0xc3/0xc4/0xc6/0xc7 send `,f` = int/max; 0xc5 sends `,s`.
"""
import struct

import x32emu

KIND = {0xC1: "int", 0xC2: "enum", 0xC3: "linf", 0xC4: "logf", 0xC5: "string", 0xC6: "fader",
        0xC7: "level"}
UNITS = ["", "ms", "s", "Hz", "dB", "%", "ft", "m", "kHz"]

# Function addresses not exported under a usable name.
CFXUNIT_UPDATE = "__ZN7Cfxunit6updateEv"
APP_GLOBAL_GUI = 0x10107C0E8   # pointer read by Cfxunit::update (+0x268: "GUI open" flag)


class Tree:
    def __init__(self, app_path):
        self.e = e = x32emu.Emu(app_path)
        # Cfxunit::update dereferences a GUI singleton; give it a zeroed object (flag clear).
        z = e.malloc(0x10000)
        e.uc.mem_write(APP_GLOBAL_GUI, struct.pack("<Q", z))
        self.root = e.malloc(0x100000)
        e.call(e.sym["__ZN5CrootC2Ev"], self.root)
        e.call(e.sym["__ZN5Cnode10createPathEv"], self.root)
        self.buf = e.malloc(1 << 16)
        self._gs = e.sym["__ZN6Cparam9getStringEPc"]
        self._fxupd = e.sym[CFXUNIT_UPDATE]

    # ------------------------------------------------------------ structure
    def kids(self, n):
        e = self.e
        out = []
        c = e.u64(n + 0x10)
        while c and c != n:
            out.append(c)
            c = e.u64(c + 8)
        return out

    def kind(self, n):
        return self.e.u32(n + 0x20)

    def is_param(self, n):
        return self.kind(n) >= 0xC0

    def name(self, n):
        return self.e.cstr(self.e.u64(n + 0x38))

    def path(self, n):
        return self.e.cstr(self.e.u64(n + 0x40))

    def find(self, path):
        n = self.root
        for p in path.strip("/").split("/"):
            n = next(k for k in self.kids(n) if self.name(k) == p)
        return n

    # ---------------------------------------------------------------- params
    def get_int(self, p):
        return self.e.i32(p + 0x5C)

    def set_int_raw(self, p, v):
        """Write the value without Cparam::setInt (which notifies GUI/MIDI listeners)."""
        self.e.uc.mem_write(p + 0x5C, struct.pack("<i", v))

    def text(self, p, v=None):
        """Cparam::getString() for the current value, or for value v (restored afterwards)."""
        e = self.e
        if v is not None:
            old = self.get_int(p)
            self.set_int_raw(p, v)
        n = e.call(self._gs, p, self.buf)
        s = e.rd(self.buf, n).decode("latin-1") if n else e.cstr(self.buf)
        if v is not None:
            self.set_int_raw(p, old)
        return s

    def raw(self, p):
        """Raw definition fields of a Cparam."""
        e = self.e
        k = self.kind(p)
        d = {
            "name": self.name(p), "code": k, "kind": KIND.get(k, hex(k)),
            "imin": e.i32(p + 0x4C), "imax": e.i32(p + 0x50),
            "f0": e.f32(p + 0x54), "f1": e.f32(p + 0x58),
            "unit": UNITS[e.u32(p + 0x6C)] if e.u32(p + 0x6C) < len(UNITS) else str(e.u32(p + 0x6C)),
            "cur": e.i32(p + 0x5C),
        }
        ptr = e.u64(p + 0x60)
        if k == 0xC2:
            d["enum"] = [e.cstr(e.u64(ptr + 8 * i)) for i in range(d["imax"] + 1)]
            d["fmt"] = None
        else:
            d["fmt"] = e.cstr(ptr) if ptr else None
        d["f0_bits"] = e.u32(p + 0x54)
        d["f1_bits"] = e.u32(p + 0x58)
        return d

    # ---------------------------------------------------------------- output
    def scn_text(self, node=None, size=8 << 20):
        """Cnode::getAllParams(buf, 0, 0, size): the app's .scn serialiser for a subtree."""
        node = node or self.root
        big = self.e.malloc(size)
        n = self.e.call(self.e.sym["__ZN5Cnode12getAllParamsEPciii"], node, big, 0, 0, size)
        return self.e.rd(big, n).decode("latin-1")

    def fx_set_type(self, fxnode, type_index):
        """Select an FX algorithm the way the console does: write /fx/N/type, run Cfxunit::update."""
        tp = self.e.u64(fxnode + 0x50)
        self.set_int_raw(tp, type_index)
        self.e.call(self._fxupd, fxnode)

    def fx_params(self, fxnode):
        arr = self.e.u64(fxnode + 0x68)
        return [self.e.u64(arr + 8 * i) for i in range(64)]

    def mute_notifications(self):
        """Patch Cnode::notify and Cparam::update to `ret` (in emulator memory only): value changes then no longer
        reach GUI/MIDI/DSP listeners, which need the app's runtime singletons. Block reconfiguration
        that the console does on notify (FX type -> /fx/N/par definitions) is replayed explicitly
        by parse_line()."""
        for f in ("__ZN5Cnode6notifyEP6Cparam", "__ZN6Cparam6updateEv",  # update: parent->update()
                  "__ZN9Cuserslot6updateEv", "__ZN8Crouting6updateEv"):  # param subclasses
            a = self.e.sym[f]
            self.e.uc.mem_write(a, x32emu.RET)
            self.e.uc.ctl_remove_cache(a, a + 4)  # drop translated blocks of the old code

    def parse_line(self, line):
        """Feed one .scn line to the app's own parser (Cnode::processLine on the root).
        Call mute_notifications() first."""
        s = self.e.wstr(line)
        pp = self.e.malloc(8)
        self.e.uc.mem_write(pp, struct.pack("<Q", self.root))
        r = self.e.call(self.e.sym["__ZN5Cnode11processLineEPKcPPS_"], self.root, s, pp)
        parts = line.split()
        if parts and len(parts[0].split("/")) == 3 and parts[0].startswith("/fx/"):
            self.e.call(self._fxupd, self.find(parts[0]))  # /fx/N <type>: rebuild par defs
        return r
