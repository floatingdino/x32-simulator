"""Emulate X32-Edit's file writers (scene, snippet, show, library presets, banks) and its init load.

Everything here runs X32-Edit 4.4.1's own functions inside the Unicorn harness (x32emu/x32tree); the
app is never executed natively. Globals that the savers dereference are pointed at objects we build
in emulator memory:

    _root    0x10107C0D0  Croot (the console parameter tree; built by x32tree.Tree)
    _preset  0x10107C0D8  Preset (a dummy whose +0x340 points at our Cfileio buffer object)
    _local   0x10107C0E0  Clocal (X32-Edit's own GUI-state tree: snippet filter checkboxes etc.)
    _osc_comm 0x10107C0E8 zeroed object: +0x268 "connected" flag = 0, i.e. offline editing

Every writer ends in `Cfileio::savePreset(juce::String path, const char *buf, int len, bool)` (or,
for banks and FX-window saves, `juce::File::replaceWithData(buf, len)`). We put a code hook on those
two functions that copies (buf, len) out and stops the emulation, so we capture the exact bytes the
app would write to disk without touching juce's file I/O.

Croot layout facts used here (pointers inside the Croot object, all verified by path):
    root+0x050[i]  /ch/NN etc. (top-level strip nodes, selected by /-stat/selidx)
    root+0x0c8[i]  /fx/1../fx/8, then /config, /headamp/...  (snippet + FX library sources)
    root+0x620     /-show (console show)    root+0x650  /-show (PC show; X32-Edit's own)
    root+0x628     /-libs                    root+0x658  /-guiprefs (bank1..4 at +0x1c8[i])
Croot has two `-show` children with identical subtrees: the first (what processLine finds) is the
console's show, the second is the PC show file that X32-Edit edits and saves to `.shw`.

Run with the Unicorn venv (see docs/research/x32-edit-schema.md section 1):
    VENV/bin/python -I tools/schema-extract/x32files.py --app fixtures/extracted/X32-Edit.app \\
        --out fixtures/formats
"""
import argparse
import os
import re
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import x32emu  # noqa: E402
import x32tree  # noqa: E402
from unicorn import UC_HOOK_CODE  # noqa: E402
from unicorn.arm64_const import UC_ARM64_REG_X0, UC_ARM64_REG_X1, UC_ARM64_REG_X2, \
    UC_ARM64_REG_X3  # noqa: E402

G_ROOT = 0x10107C0D0
G_PRESET = 0x10107C0D8
G_LOCAL = 0x10107C0E0

# Console model index (`_Xmdl`) -> embedded init config. `MixerSetup::comboBoxChanged` ("Initialize ALL
# settings", offline) and `MainContentComponent::MainContentComponent` (app start) both run
# `root->loadFromRcFile(init_table[_Xmdl], *size_table[_Xmdl])`; the tables are at 0x10101CA88 and
# 0x10101CA48 and point at `_binary_11` .. `_binary_18`.
INIT_TABLE = 0x10101CA88
INIT_SIZE_TABLE = 0x10101CA48
N_MODELS = 8
# `SetupModuleTabbedComponent::processMessage` sets `_Xmdl` from the console's model string (/xinfo):
MODELS = ["X32", "M32", "M32R", "X32C", "X32P", "T8", "X32RACK", "X32CORE"]  # "M32C" -> 8: no init table
# `_binary_20`: the console's own "# default system preferences" (/-prefs) file. X32-Edit embeds it but
# never references it; x32defaults.py applies it to /-prefs as the console's power-on preferences.
SYSPREFS = "_binary_20"

CURPATH = 0x101067A60         # juce::String curpath (Preset::run reads it)
JUCE_EMPTY_TEXT = 0x101062150  # juce::emptyString + 0x10: the text of an empty juce::String
BUFSZ = 100000            # every saver uses a 100000-byte buffer (0x186a0)


def appbin(path):
    if os.path.isdir(path):
        path = os.path.join(path, "Contents", "MacOS", "X32-Edit")
    return path


class FileEmu(x32tree.Tree):
    def __init__(self, app_path):
        super().__init__(appbin(app_path))
        e = self.e
        self.mute_notifications()
        e.uc.mem_write(G_ROOT, struct.pack("<Q", self.root))
        # X32-Edit's local GUI tree (snippet filters live at local/scenes/savebits)
        self.local = e.malloc(0x10000)
        e.call(e.sym["__ZN6ClocalC2Ev"], self.local)
        e.call(e.sym["__ZN5Cnode10createPathEv"], self.local)
        e.uc.mem_write(G_LOCAL, struct.pack("<Q", self.local))
        # Cfileio object (+0 buffer, +0x10 length) hung off a dummy Preset (+0x340)
        self.fio = e.malloc(0x100)
        self.fbuf = e.malloc(BUFSZ + 0x1000)
        e.uc.mem_write(self.fio, struct.pack("<Q", self.fbuf))
        self.preset = e.malloc(0x1000)
        e.uc.mem_write(self.preset + 0x340, struct.pack("<Q", self.fio))
        e.uc.mem_write(G_PRESET, struct.pack("<Q", self.preset))
        # capture hooks
        self._cap = None
        for name, regs in (("__ZN7Cfileio10savePresetEN4juce6StringEPKcib", (UC_ARM64_REG_X2, UC_ARM64_REG_X3)),
                           ("__ZNK4juce4File15replaceWithDataEPKvm", (UC_ARM64_REG_X1, UC_ARM64_REG_X2))):
            a = e.sym[name]
            e.uc.hook_add(UC_HOOK_CODE, self._hook(regs), begin=a, end=a)
        self.console_show = e.u64(self.root + 0x620)
        self.pc_show = e.u64(self.root + 0x650)
        self.libs = e.u64(self.root + 0x628)
        self.guiprefs = e.u64(self.root + 0x658)

    def _hook(self, regs):
        def h(uc, addr, size, data):
            e = self.e
            buf, n = e.r(regs[0]), e.r(regs[1]) & 0xFFFFFFFF
            self._cap = e.rd(buf, n)
            e.w(UC_ARM64_REG_X0, 1)
            uc.emu_stop()
        return h

    def capture(self, func, *args):
        self._cap = None
        self.e.call(self.e.sym[func] if isinstance(func, str) else func, *args)
        if self._cap is None:
            raise RuntimeError(f"{func}: no file write captured")
        return self._cap

    # -------------------------------------------------------------- helpers
    def set_node(self, node, values):
        """Cnode::updateFromStringPos: assign whitespace-separated values to a node's params in order."""
        e = self.e
        s = e.wstr(" " + values)
        pos = e.malloc(4)
        return e.call(e.sym["__ZN5Cnode19updateFromStringPosEPKcRi"], node, s, pos)

    def child(self, node, *names):
        for nm in names:
            node = next(k for k in self.kids(node) if self.name(k) == nm)
        return node

    def show_item(self, kind, idx, show=None):
        """/-show/showfile/{cue,scene,snippet}/NNN of the PC show (the one X32-Edit saves)."""
        base = {"cue": 0x58, "scene": 0xFF8, "snippet": 0x1318}[kind]
        sf = self.e.u64((show or self.pc_show) + 0x50)
        return self.e.u64(sf + base + 8 * idx)

    # ------------------------------------------------------------- init load
    def init_blob(self, model=0):
        e = self.e
        a = e.u64(INIT_TABLE + 8 * model) & 0xFFFFFFFFF
        n = e.i32(e.u64(INIT_SIZE_TABLE + 8 * model) & 0xFFFFFFFFF)
        return e.rd(a, n)

    def load_init(self, model=0):
        """Replay Cnode::loadFromRcFile(init[model]) line by line (same splitting as the app: a line
        ends at any byte < 0x20 or >= 0x80, max 511 chars, one persistent 'current node' pointer for
        relative lines). After every `/fx/N <type>` line we run Cfxunit::update, which the app does
        through its notify chain (muted here), so /fx/N/par values are parsed with the right
        definitions. Returns the list of lines processLine rejected (returned 0)."""
        e = self.e
        blob = self.init_blob(model)
        pp = e.malloc(8)
        e.uc.mem_write(pp, struct.pack("<Q", self.root))
        pl = e.sym["__ZN5Cnode11processLineEPKcPPS_"]
        buf = e.malloc(0x400)
        rejected = []
        for raw in re.split(rb"[\x00-\x1f\x80-\xff]+", blob):
            if not raw:
                continue
            e.uc.mem_write(buf, raw[:0x1FF] + b"\0")
            if e.call(pl, self.root, buf, pp) == 0:
                rejected.append(raw.decode("latin-1"))
            m = re.match(rb"/fx/(\d)(\s|$)", raw)
            if m:
                e.call(self._fxupd, self.find("/fx/" + m.group(1).decode()))
        return rejected

    def subtree_text(self, node, strip=0, pos=0):
        """Cnode::getAllParams(buf, pos, strip, size): serialise `node` and its children. `strip` chars
        are cut from the front of every path (path length + 1 gives node-relative lines)."""
        e = self.e
        big = e.malloc(BUFSZ + 0x1000)
        n = e.call(e.sym["__ZN5Cnode12getAllParamsEPciii"], node, big, pos, strip, BUFSZ)
        return e.rd(big + pos, n - pos).decode("latin-1")

    # --------------------------------------------------------------- writers
    def scene_file(self, idx=0, header='"" "" %000000000 1'):
        """SceneControl::saveScene: body = root->getAllParams(buf, 128, 0); then Cfileio::saveScene(idx)
        writes the 128-byte header from /-show/showfile/scene/idx and calls savePreset."""
        e = self.e
        n = e.call(e.sym["__ZN5Cnode12getAllParamsEPciii"], self.root, self.fbuf, 128, 0, BUFSZ)
        e.uc.mem_write(self.fio + 0x10, struct.pack("<i", n))
        self.set_node(self.show_item("scene", idx), header)
        return self.capture("__ZN7Cfileio9saveSceneEi", self.fio, idx)

    def snippet_file(self, idx=0, name="Snippet", filters=None):
        """SnippetControl::saveBit(idx) on the PC show. `filters` maps local/scenes/savebits param
        index -> 0/1 (27 eventtyp, 32 channels, ..; see snippet_filter_names()); None = all on."""
        e = self.e
        sb = self.child(self.local, "scenes", "savebits")
        for i, k in enumerate(self.kids(sb)):
            self.set_int_raw(k, 1 if filters is None else int(filters.get(i, 0)))
        # the new snippet's name is taken from X32-Edit's local name field (local/scenes +0x498)
        np = e.u64(e.u64(self.local + 0x78) + 0x498)
        e.call(e.sym["__ZN6Cparam9setStringEPKci"], np, e.wstr(name), len(name))
        this = e.malloc(0x1000)
        e.uc.mem_write(this + 0x4F8, struct.pack("<Q", self.pc_show))
        e.uc.mem_write(this + 0x514, struct.pack("<i", idx))
        return self.capture("__ZN14SnippetControl7saveBitEi", this, idx)

    def snippet_filter_names(self):
        sb = self.child(self.local, "scenes", "savebits")
        return [self.name(k) for k in self.kids(sb)]

    def show_file(self, show_values=None, cues=(), scenes=(), snippets=()):
        """Preset::run (the show-save thread) on the PC show. cues/scenes/snippets are (idx, values)
        pairs written into /-show/showfile/{cue,scene,snippet}/idx first; show_values goes to
        /-show/showfile/show."""
        e = self.e
        sf = e.u64(self.pc_show + 0x50)
        if show_values:
            self.set_node(self.child(sf, "show"), show_values)
        for kind, items in (("cue", cues), ("scene", scenes), ("snippet", snippets)):
            for idx, vals in items:
                self.set_node(self.show_item(kind, idx), vals)
        this = e.malloc(0x1000)
        e.uc.mem_write(this + 0x340, struct.pack("<Q", self.fio))
        # `curpath` (a juce::String global) must point at string data; use juce::String's empty text
        e.uc.mem_write(CURPATH, struct.pack("<Q", JUCE_EMPTY_TEXT))
        return self.capture("__ZN6Preset3runEv", this)

    def _savenode2file(self, node, strip):
        """Cfileio::saveNode2File(juce::File, node, strip) with a dummy non-directory file name."""
        e = self.e
        fname = e.wstr("/tmp/x")          # only its first byte is tested; stat() is stubbed to 0
        f = e.malloc(16)
        e.uc.mem_write(f, struct.pack("<Q", fname))
        return self.capture("__ZN7Cfileio13saveNode2FileEN4juce4FileEP5Cnodei", f, node, strip)

    def bank_file(self, bank=1):
        """ChannelMixer 'Save as bank preset...' (.bnk): saveNode2File(/-guiprefs/bankN, len+1)."""
        node = self.e.u64(self.e.u64(self.guiprefs + 0x1C8) + 8 * (bank - 1))
        return self._savenode2file(node, self.e.u32(node + 0x48) + 1)

    def fxwindow_file(self, slot=1):
        """Cfxinfobox save button: saveNode2File(/fx/N, 6)."""
        node = self.e.u64(self.root + 0xC8 + 8 * (slot - 1))
        return self._savenode2file(node, 6)

    def lib_preset(self, kind, slot, name, source=1, flags=None):
        """Library save (LibraryChannel/Effects/Routing::buttonClicked): copy2Buffer then
        Preset::saveLibPreset(kind, slot, len, buf, name, flags). kind 0 channel (`source` =
        /-stat/selidx strip index, 0 = ch01), 1 effect (`source` = FX slot 1..8), 2 routing.
        Channel flags default to the scope bitmask of the embedded factory presets (%0011111100111100);
        FX flags are always fxalg_sequence[slot][type] (the algorithm id), as the app computes it."""
        e = self.e
        this = e.malloc(0x1000)
        nm = e.wstr(name)
        if kind == 0:
            self.set_int_raw(self.child(self.root, "-stat", "selidx"), source)
            e.call(e.sym["__Z11copy2Bufferv"])
            buf, n = e.sym["__ZL7copybuf.7596"], e.i32(e.sym["__ZL9copycount"])
            fl = 0b0011111100111100 if flags is None else flags
        elif kind == 1:
            e.call(e.sym["__ZN14LibraryEffects11copy2BufferEi"], this, source - 1)
            buf, n = e.sym["__ZL7copybuf"], e.i32(this + 0x168)
            fx = self.find(f"/fx/{source}")
            tidx = self.get_int(e.u64(fx + 0x50))
            seq = e.u64(0x10101D268 + 8 * (source - 1))
            fl = e.u8(seq + tidx)
        elif kind == 2:
            e.call(e.sym["__ZN14LibraryRouting11copy2BufferEv"], this)
            buf, n = e.sym["__ZL7copybuf.7406"], e.i32(this + 0x168)
            fl = 0 if flags is None else flags
        else:
            raise ValueError(kind)
        return self.capture("__ZN6Preset13saveLibPresetEiiiPcPKci", self.preset, kind, slot, n, buf, nm, fl)


def factory_presets(f):
    """The library presets embedded as `_binary_NNN` resources (`#2.0#` header), in address order."""
    e = f.e
    out = []
    for sym, addr in sorted(e.sym.items(), key=lambda kv: kv[1]):
        if re.fullmatch(r"_binary_\d+", sym) and sym + "_size" in e.sym:
            data = e.rd(addr, e.i32(e.sym[sym + "_size"]))
            if data.startswith(b"#2.0#"):
                out.append((sym[1:], data))
    return out


def main():
    ap = argparse.ArgumentParser(description="Write emulator-produced sample files of every X32-Edit format.")
    ap.add_argument("--app", required=True, help="X32-Edit.app (or the Mach-O inside it)")
    ap.add_argument("--out", required=True, help="directory for the sample files (fixtures/formats)")
    ap.add_argument("--dump-presets", metavar="DIR",
                    help="also extract the 134 embedded factory presets (not committed: Behringer content)")
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)

    def w(name, data):
        open(os.path.join(a.out, name), "wb").write(data)
        print(f"{name}: {len(data)} bytes, {data.count(10)} lines")

    f = FileEmu(a.app)
    if a.dump_presets:
        os.makedirs(a.dump_presets, exist_ok=True)
        n = 0
        for name, data in factory_presets(f):
            ext = {"0": "chn", "1": "efx", "2": "rou"}[data.split(b'"')[2].split()[0].decode()]
            open(os.path.join(a.dump_presets, f"{name}.{ext}"), "wb").write(data)
            n += 1
        print(f"{n} factory presets -> {a.dump_presets}")
    f.load_init(0)
    # a few edits so the samples are not all-default
    for line in ('/ch/01/config "Kick" 1 RD 1', '/ch/01/eq ON', '/ch/01/eq/1 LShv 80 +3.00 2.0',
                 '/ch/02/config "Snare" 1 YE 2', '/ch/01/mix ON -10.0 ON +0 OFF   -oo'):
        f.parse_line(line)
    w("sample.scn", f.scene_file(0, '"Sample" "x32files.py" %000000101 1'))
    # snippet: event types 1+2 (bits 0,1) for channels 1+2 (filters 27,28)
    names = f.snippet_filter_names()
    ch0 = names.index("channels")
    w("sample.snp", f.snippet_file(1, "Ch1-2 cfg", {0: 1, 1: 1, ch0: 1, ch0 + 1: 1}))
    w("sample.shw", f.show_file(
        cues=[(0, '100 "Intro" 0 0 -1 0 1 0 0'), (1, '110 "Verse" 0 0 1 0 1 0 0')],
        scenes=[(0, '"Sample" "x32files.py" %000000101 1')]))
    w("sample.chn", f.lib_preset(0, 4, "Kick", 0))
    w("sample.efx", f.lib_preset(1, 5, "Hall", 2))
    w("sample.rou", f.lib_preset(2, 6, "Default IO"))
    w("sample-fxwindow.efx", f.fxwindow_file(2))
    w("sample.bnk", f.bank_file(1))


if __name__ == "__main__":
    main()
