"""X007: extract X32-Edit 4.4.1's EQ / low-cut / key-filter / dynamics / gate display curves.

Usage (about 1-2 min, deterministic):
    python3 -m venv VENV && VENV/bin/pip install unicorn capstone lief
    VENV/bin/python -I tools/curve-extract/x32curves.py [--app fixtures/extracted/X32-Edit.app] \
        [--out data/reference-curves] [--only eq,xover,combined,lowcut,keyfilter,dyn,gate]

Everything is computed by X32-Edit's own code running function by function in Unicorn (see x32curvelib.py):
    CeqCurve::setCoeffs -> eqHelper   (EQ band biquads, incl. mtx/main BU6..LR24 crossover types)
    CeqCurve::setHpfCoeffs            (channel low cut)
    CenvCurve::setCoeffs              (gate/dyn key filter)
    CeqCurve::paint / CenvCurve::paint (the drawing loops: we capture omega and |H|^2 at their log() call
                                        and check our re-evaluation of the traced biquads against them)
    Cdyngraph::setDynDiag / setGateDiag (static transfer curves, decoded from the per-pixel arrays they fill)
Parameters come from the real Cparam objects of the app's own tree (Croot, via X003's x32tree), set by int step
and converted with Cparam::getFloat, so every value is exactly on the console's step grid.
"""
import argparse
import cmath
import json
import math
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import x32curvelib as L  # noqa: E402

sys.path.insert(0, os.path.join(HERE, "..", "schema-extract"))
import x32tree  # noqa: E402

from unicorn.arm64_const import UC_ARM64_REG_D0, UC_ARM64_REG_X26  # noqa: E402

FS_DISPLAY = 96000.0           # every X32-Edit curve: K = tan(pi f / 96000), evaluated at w = 2 pi f / 96000
ROOT_GLOBAL = 0x10107C0D0      # `_root` (Croot*) read by setCoeffs / setDynDiag / setGateDiag
EQ_TYPES = ["LCut", "LShv", "PEQ", "VEQ", "HShv", "HCut"]
XO_TYPES = ["BU6", "BU12", "BS12", "LR12", "BU18", "BU24", "BS24", "LR24"]  # mtx/main eq/1 and eq/6 only
KEY_TYPES = ["LC6", "LC12", "HC6", "HC12", "1.0", "2.0", "3.0", "5.0", "10.0"]
GATE_MODES = ["EXP2", "EXP3", "EXP4", "GATE", "DUCK"]

# Code addresses inside the paint loops (X32-Edit 4.4.1 arm64)
EQ_PAINT_SINCOS = 0x100342284   # bl ___sincos_stret, d0 = omega
EQ_PAINT_LOG = 0x1003421FC      # bl _log, d0 = prod |H_k|^2 (main loop)
EQ_PAINT_END = 0x1003425C4      # after the curve loop
ENV_PAINT_SINCOS = 0x10034136C
ENV_PAINT_LOG = 0x1003413DC
ENV_PAINT_AFTER = 0x100341424   # loop exit (f > 48 kHz) -> stop

# Standard frequency grid for the exported magnitudes: 1/12 octave, 20 Hz .. 20 kHz (121 points)
FREQ = [round(20.0 * 2 ** (i / 12.0), 4) for i in range(0, 12 * 10 + 1)]
FREQ = [f for f in FREQ if f <= 20480.0]


# ------------------------------------------------------------------ biquad math (layout of CeqCurve)
def sec_h(c, f, fs=FS_DISPLAY):
    """c = (b2, b0, b1, A2, A1) as stored by eqHelper/CeqCurve; H = (b0+b1 z^-1+b2 z^-2)/(1-A1 z^-1-A2 z^-2)."""
    b2, b0, b1, A2, A1 = c
    z = cmath.exp(-2j * math.pi * f / fs)
    return (b0 + b1 * z + b2 * z * z) / (1.0 - A1 * z - A2 * z * z)


def casc_db(secs, f):
    h = 1.0
    for c in secs:
        h *= sec_h(c, f)
    a = abs(h)
    return 20.0 * math.log10(a) if a > 0 else -999.0, math.degrees(cmath.phase(h))


def paint_mag2(secs, w):
    """Exactly the arithmetic of CeqCurve::paint for one point (double)."""
    s, c = math.sin(w), math.cos(w)
    c2 = s * -2.0 * s + 1.0
    s2 = s * (c + c)
    p = 1.0
    for b2, b0, b1, A2, A1 in secs:
        nr = b0 + b1 * c + b2 * c2
        ni = -(b2 * s2) - b1 * s
        dr = (A1 * c + -1.0) + A2 * c2
        di = -(A2 * s2) - A1 * s
        p *= (nr * nr + ni * ni) / (dr * dr + di * di)
    return p


def to_list(secs):
    """Export as [b0, b1, b2, a1, a2] (a = -A), normal DF convention, fs = 96 kHz."""
    return [[b0, b1, b2, -A1, -A2] for (b2, b0, b1, A2, A1) in secs]


def rnd(x, n=4):
    return round(x, n)


# ------------------------------------------------------------------ app wrapper
class App:
    def __init__(self, app):
        x32tree.x32emu.Emu = L.CurveEmu
        self.t = t = x32tree.Tree(app)
        self.e = e = t.e
        e.uc.mem_write(ROOT_GLOBAL, struct.pack("<Q", t.root))
        # GUI side effects -> no-ops (emulator memory only)
        for s in ("__ZN4juce9Component24internalRepaintUncheckedENS_9RectangleIiEEb",
                  "__ZNK4juce8Graphics7fillAllENS_6ColourE", "__ZN4juce8Graphics9setColourENS_6ColourE",
                  "__ZNK4juce8Graphics8drawLineEfffff",
                  "__ZNK4juce8Graphics10strokePathERKNS_4PathERKNS_14PathStrokeTypeERKNS_15AffineTransformE",
                  "__ZN4juce4Path6lineToEff"):
            e.stub(s)
        self.strips = e.u64(t.root + 0x50)
        self.trace = []
        self._w = None
        e.hook_at(EQ_PAINT_SINCOS, self._on_sincos)
        e.hook_at(ENV_PAINT_SINCOS, self._on_sincos)
        e.hook_at(EQ_PAINT_LOG, self._on_log)
        e.hook_at(ENV_PAINT_LOG, self._on_log)
        e.hook_at(EQ_PAINT_END, lambda em: em.uc.emu_stop())
        e.hook_at(ENV_PAINT_AFTER, lambda em: em.uc.emu_stop())
        self.gfx = e.malloc(0x100)
        ctx = e.malloc(0x100)
        vt = e.malloc(0x400)
        e.uc.mem_write(vt, struct.pack("<128Q", *([e.SENTINEL + 0x10] * 128)))
        e.uc.mem_write(e.SENTINEL + 0x10, L.x32emu.RET)
        e.uc.mem_write(ctx, struct.pack("<Q", vt))
        e.uc.mem_write(self.gfx + 8, struct.pack("<Q", ctx))

    def _dreg(self):
        return struct.unpack("<d", struct.pack("<Q", self.e.r(UC_ARM64_REG_D0)))[0]

    def _on_sincos(self, em):
        self._w = self._dreg()

    def _on_log(self, em):
        self.trace.append((self._w, self._dreg(), self.e.r(UC_ARM64_REG_X26)))

    # --- tree access
    def strip(self, idx):
        return self.e.u64(self.strips + 8 * idx)

    def kid(self, node, i):
        return self.e.u64(node + 0x50 + 8 * i)

    def setp(self, p, step):
        self.t.set_int_raw(p, step)

    def getf(self, p):
        self.e.call(L.S_GETFLOAT, p)
        return self.e.sreg(0)

    def eqband(self, idx, band):
        eq = self.e.u64(self.strip(idx) + 0x80)
        return self.e.u64(self.e.u64(eq + 0x50) + 8 * band)


# ------------------------------------------------------------------ CeqCurve fake object
class EqCurve:
    """A zeroed block with exactly the fields CeqCurve::CeqCurve sets that setCoeffs/paint use."""
    SIZE = 0x400

    def __init__(self, app, width=1200, height=1000):
        self.a, e = app, app.e
        self.o = e.malloc(self.SIZE)
        self.w, self.h = width, height
        self.reset()

    def reset(self):
        e, o = self.a.e, self.o
        e.uc.mem_write(o, b"\0" * self.SIZE)
        e.uc.mem_write(o, struct.pack("<Q", e.sym["__ZTV8CeqCurve"] + 0x10))
        e.uc.mem_write(o + 0x40, struct.pack("<ii", self.w, self.h))
        for k in range(10):
            e.uc.mem_write(o + 0xE8 + 0x28 * k + 8, struct.pack("<d", 1.0))  # b0 = 1 (identity)
        for j in range(5):
            e.uc.mem_write(o + 0x1D8 + 8 * j, struct.pack("<Q", o + 0xE8 + 8 * j))
        e.uc.mem_write(o + 0x218, struct.pack("<i", 30))
        e.uc.mem_write(o + 0x224, struct.pack("<f", 0.5))
        e.uc.mem_write(o + 0x22C, struct.pack("<i", 2))
        e.uc.mem_write(o + 0x280, struct.pack("<II", 0xFF000000, 0xFF000000))  # equal colours: no grid

    def section(self, k):
        return tuple(self.a.e.f64s(self.o + 0xE8 + 0x28 * k, 5))

    def set_coeffs(self, idx, band, typ, f, g, q):
        self.a.e.call_f(L.S_SETCOEFFS, self.o, idx, band, typ, fargs=(f, g, q))

    def set_hpf(self, f):
        self.a.e.call_f(L.S_SETHPF, self.o, 0, 0, fargs=(f,))

    def paint(self, idx, flags):
        """Run CeqCurve::paint; returns {curve_no: [(omega, |H|^2), ...]} (curve 0 = low cut, 1 = EQ)."""
        e, o = self.a.e, self.o
        e.uc.mem_write(o + 0x21C, struct.pack("<i", flags))
        e.uc.mem_write(o + 0x220, struct.pack("<i", idx))
        self.a.trace = []
        e.call(L.S_PAINT_EQ, o, self.a.gfx)
        return self.a.trace


def env_curve(app, typ, f):
    """CenvCurve::setCoeffs(type, f) on a fake object; returns (section, paint trace)."""
    e = app.e
    o = e.malloc(0x200)
    e.uc.mem_write(o, struct.pack("<Q", e.sym["__ZTV9CenvCurve"] + 0x10))
    e.uc.mem_write(o + 0x40, struct.pack("<ii", 400, 300))
    # paint reads the 5 coefficients through pointers at +0x110..+0x130 (set by the inlined constructor in
    # ChannelGate/ChannelComp); same arrangement as CeqCurve's +0x1d8 block: P_j = &coef[j], coef at +0xe8.
    for j in range(5):
        e.uc.mem_write(o + 0x110 + 8 * j, struct.pack("<Q", o + 0xE8 + 8 * j))
    e.call_f("__ZN9CenvCurve9setCoeffsEif", o, typ, fargs=(f,))
    sec = tuple(e.f64s(o + 0xE8, 5))
    app.trace = []
    e.call(e.sym["__ZN9CenvCurve5paintERN4juce8GraphicsE"], o, app.gfx)
    return sec, app.trace


def check_trace(trace, secs):
    """Max |dB| between paint's |H|^2 and our evaluation of the traced sections at the same omega."""
    worst = 0.0
    for w, m2, _ in trace:
        if w is None or m2 <= 0:
            continue
        ours = paint_mag2(secs, w)
        worst = max(worst, abs(10 * math.log10(m2) - 10 * math.log10(ours)))
    return worst


def curve_record(secs, extra):
    mags, phs = zip(*(casc_db(secs, f) for f in FREQ))
    d = dict(extra)
    d["biquads"] = to_list(secs)
    d["mag_db"] = [rnd(m) for m in mags]
    d["phase_deg"] = [rnd(p, 2) for p in phs]
    return d


def header(app, what):
    return {
        "format": "x32-reference-curves/1",
        "what": what,
        "source": {"app": "X32-Edit", "version": "4.4.1", "slice": "arm64", "sha256": app.e.sha256,
                   "extractor": "tools/curve-extract/x32curves.py"},
        "fs_display": FS_DISPLAY,
        "freq_hz": FREQ,
        "conventions": "biquads [b0,b1,b2,a1,a2], H(z)=(b0+b1 z^-1+b2 z^-2)/(1+a1 z^-1+a2 z^-2) at fs_display "
                       "(96 kHz: X32-Edit's display rate, NOT the console's 48/44.1 kHz); mag_db/phase_deg exact "
                       "double evaluation of the cascade on freq_hz; params are the exact float32 values "
                       "Cparam::getFloat returns for the given int steps.",
    }


# ------------------------------------------------------------------ jobs
F_STEPS = list(range(0, 201, 20))            # 20 Hz .. 20 kHz, 11 points (log 201 steps)
G_STEPS = [0, 12, 24, 36, 48, 60, 72, 84, 96, 108, 120]   # -15 .. +15 dB in 3 dB
Q_STEPS = [0, 10, 20, 30, 40, 50, 60, 71]    # Q 10 .. 0.3


def band_params(app, idx, band, t, fs, gs, qs):
    b = app.eqband(idx, band)
    pt, pf, pg, pq = (app.e.u64(b + 0x58 + 8 * i) for i in range(4))
    app.setp(pt, t)
    app.setp(pf, fs)
    app.setp(pg, gs)
    app.setp(pq, qs)
    return app.getf(pf), app.getf(pg), app.getf(pq)


def job_eq(app, out):
    """Every channel-EQ band type (identical code for ch/aux/fxrtn/bus/mtx/main bands) over a grid."""
    eqc = EqCurve(app)
    curves, worst = [], 0.0
    for t, tn in enumerate(EQ_TYPES):
        gsteps = G_STEPS if tn in ("LShv", "PEQ", "VEQ", "HShv") else [60]
        for fs in F_STEPS:
            for gs in gsteps:
                if gs == 60 and len(gsteps) > 1:
                    continue  # 0 dB: flat
                for qs in (Q_STEPS if tn in ("PEQ", "VEQ") else (Q_STEPS[0], Q_STEPS[-1])):
                    f, g, q = band_params(app, 0, 1, t, fs, gs, qs)
                    eqc.reset()
                    eqc.set_coeffs(0, 1, t, f, g, q)
                    sec = eqc.section(1)
                    tr = eqc.paint(0, 0)
                    dev = check_trace(tr, [eqc.section(k) for k in range(4)])
                    worst = max(worst, dev)
                    curves.append(curve_record([sec], {
                        "case": f"{tn} f={f:.6g} g={g:+.2f} q={q:.4g}",
                        "type": tn, "steps": {"f": fs, "g": gs, "q": qs},
                        "params": {"f": f, "g": g, "q": q}, "check_max_dev_db": float(f"{dev:.2e}")}))
    q_dep = {}  # shelves/cuts: two extreme q per (f, g) prove q is ignored
    for tn in EQ_TYPES:  # does the band depend on q / g?
        cs = [c for c in curves if c["type"] == tn]
        by = {}
        for c in cs:
            by.setdefault((c["steps"]["f"], c["steps"]["g"]), set()).add(tuple(map(tuple, c["biquads"])))
        q_dep[tn] = any(len(v) > 1 for v in by.values())
    h = header(app, "EQ band types LCut/LShv/PEQ/VEQ/HShv/HCut (CeqCurve::setCoeffs -> eqHelper 16..21)")
    h.update({"q_dependent": q_dep, "paint_check_max_dev_db": worst, "curves": curves})
    dump(out, "eq-bands.json", h)
    print(f"eq-bands: {len(curves)} curves, paint check worst {worst:.2e} dB, q-dependent {q_dep}")


def job_xover(app, out):
    """mtx/main eq/1 and eq/6 BU6..LR24 types (two sections for 18/24 dB slopes)."""
    eqc = EqCurve(app)
    curves, worst = [], 0.0
    for strip, sname in ((64, "mtx/01"), (70, "main/st")):
        for band in (0, 5):
            for ti, tn in enumerate(XO_TYPES):
                for fs in F_STEPS:
                    for gs, qs in ((60, 35), (120, 0)):  # also prove g/q are ignored
                        # put the other edge band on PEQ so its slot is not suppressed
                        other = app.eqband(strip, 5 - band)
                        app.setp(app.e.u64(other + 0x58), 2)
                        f, g, q = band_params(app, strip, band, 6 + ti, fs, gs, qs)
                        eqc.reset()
                        eqc.set_coeffs(strip, band, 6 + ti, f, g, q)
                        secs = [eqc.section(k) for k in range(6)]
                        used = [k for k in range(6) if secs[k] != (0.0, 1.0, 0.0, 0.0, 0.0)]
                        tr = eqc.paint(strip, 0)
                        dev = check_trace(tr, secs)
                        worst = max(worst, dev)
                        curves.append(curve_record([secs[k] for k in used], {
                            "case": f"{sname} eq/{band + 1} {tn} f={f:.6g}", "strip": sname, "band": band + 1,
                            "type": tn, "steps": {"f": fs, "g": gs, "q": qs},
                            "params": {"f": f, "g": g, "q": q}, "sections_used": used,
                            "check_max_dev_db": float(f"{dev:.2e}")}))
    h = header(app, "mtx/main edge-band crossover types BU6..LR24 (CeqCurve::setCoeffs special cases)")
    h.update({"paint_check_max_dev_db": worst, "curves": curves})
    dump(out, "eq-xover.json", h)
    print(f"eq-xover: {len(curves)} curves, paint check worst {worst:.2e} dB")


def job_combined(app, out):
    """Whole-EQ curves exactly as CeqCurve::paint sums them: ch 4-band (+ low cut curve) and bus/mtx 6-band."""
    import random
    rng = random.Random(7)
    eqc = EqCurve(app)
    curves, worst = [], 0.0
    for case in range(24):
        strip = [0, 32, 48, 64][case % 4]
        nb = 4 if strip < 48 else 6
        eqc.reset()
        bands = []
        for b in range(nb):
            t = rng.choice([0, 1, 2, 3, 4, 5] if not (strip == 64 and b in (0, 5)) else list(range(14)))
            fs, gs, qs = rng.randrange(201), rng.randrange(121), rng.randrange(72)
            f, g, q = band_params(app, strip, b, t, fs, gs, qs)
            bands.append({"band": b + 1, "type": (EQ_TYPES + XO_TYPES)[t], "steps": [fs, gs, qs],
                          "params": [f, g, q]})
        for b, bd in enumerate(bands):
            t = (EQ_TYPES + XO_TYPES).index(bd["type"])
            eqc.set_coeffs(strip, b, t, *bd["params"])
        nsec = 4 if strip <= 47 else 6
        secs = [eqc.section(k) for k in range(nsec)]
        tr = eqc.paint(strip, 0)
        dev = check_trace(tr, secs)
        worst = max(worst, dev)
        curves.append(curve_record(secs, {"case": f"strip {strip} random {case}", "strip_index": strip,
                                          "bands": bands, "check_max_dev_db": float(f"{dev:.2e}")}))
    h = header(app, "complete EQ (all bands cascaded) as CeqCurve::paint draws it; random settings")
    h.update({"paint_check_max_dev_db": worst, "curves": curves})
    dump(out, "eq-combined.json", h)
    print(f"eq-combined: {len(curves)} curves, paint check worst {worst:.2e} dB")


def job_lowcut(app, out):
    """Channel low cut (preamp hpf) as drawn: CeqCurve::setHpfCoeffs (slope is NOT an input)."""
    eqc = EqCurve(app)
    pre = app.e.u64(app.strip(0) + 0x60)  # /ch/01/preamp
    pf = None
    for i in range(8):
        k = app.kid(pre, i)
        if k and app.t.name(k) == "hpf":
            pf = k
    assert pf, "no /ch/01/preamp/hpf"
    curves, worst = [], 0.0
    for fs in range(0, 101, 5):
        app.setp(pf, fs)
        f = app.getf(pf)
        eqc.reset()
        eqc.set_hpf(f)
        secs = [eqc.section(4), eqc.section(5)]
        tr = eqc.paint(0, 2)       # flags 2: curve 0 = low cut sections 4..5
        dev = check_trace([p for p in tr if p[2] == 0], secs)  # x26 = curve number
        worst = max(worst, dev)
        curves.append(curve_record(secs, {"case": f"hpf f={f:.6g}", "steps": {"hpf": fs}, "params": {"f": f},
                                          "check_max_dev_db": float(f"{dev:.2e}")}))
    h = header(app, "channel low cut /ch/NN/preamp/hpf as drawn (always 4th-order Butterworth, any hpslope)")
    h.update({"paint_check_max_dev_db": worst, "curves": curves})
    dump(out, "lowcut.json", h)
    print(f"lowcut: {len(curves)} curves, paint check worst {worst:.2e} dB")


def job_keyfilter(app, out):
    gate = app.e.u64(app.strip(0) + 0x68)
    flt = None
    for i in range(12):
        k = app.kid(gate, i)
        if k and app.t.name(k) == "filter":
            flt = k
    pf = app.e.u64(flt + 0x50 + 16)  # on, type, f
    curves, worst = [], 0.0
    for ti, tn in enumerate(KEY_TYPES):
        for fs in range(0, 201, 20):
            app.setp(pf, fs)
            f = app.getf(pf)
            sec, tr = env_curve(app, ti, f)
            dev = check_trace(tr, [sec])
            worst = max(worst, dev)
            curves.append(curve_record([sec], {"case": f"{tn} f={f:.6g}", "type": tn, "steps": {"f": fs},
                                               "params": {"f": f}, "check_max_dev_db": float(f"{dev:.2e}")}))
    h = header(app, "gate/dyn key (side-chain) filter LC6/LC12/HC6/HC12/BP Q1..10 (CenvCurve::setCoeffs)")
    h.update({"paint_check_max_dev_db": worst, "curves": curves})
    dump(out, "keyfilter.json", h)
    print(f"keyfilter: {len(curves)} curves, paint check worst {worst:.2e} dB")


def diag(app, func, idx, n, rng_db):
    """Run Cdyngraph::set{Dyn,Gate}Diag on a fake Cdyngraph (width = height = n) and decode the curve."""
    e = app.e
    o = e.malloc(0x100 + 4 * n + 0x100)
    e.uc.mem_write(o, struct.pack("<Q", e.sym["__ZTV9Cdyngraph"] + 0x10))
    e.uc.mem_write(o + 0x40, struct.pack("<ii", n, n))
    e.call(e.sym[func], o, idx)
    ys = struct.unpack(f"<{n}f", e.rd(o + 0x100, 4 * n))
    ins = [(L.f32(L.f32(i / L.f32(n)) - 1.0)) * rng_db for i in range(n)]
    outs = [-(y - L.f32(0.4)) * rng_db / n for y in ys]
    return ins, outs


def node_params(app, node, names):
    d = {}
    for i in range(16):
        k = app.kid(node, i)
        if k and app.t.is_param(k):
            d[app.t.name(k)] = k
    return [d[n] for n in names]


SUB = 4  # export every 4th pixel of the app's diagram


def job_dyn(app, out):
    dyn = app.e.u64(app.strip(0) + 0x70)
    pm, penv, pthr, pratio, pknee = node_params(app, dyn, ["mode", "env", "thr", "ratio", "knee"])
    ratios = app.t.raw(pratio)["enum"]
    N = 1200
    curves = []
    for mode in (0, 1):
        for ts in (0, 30, 60, 90, 120):            # thr -60..0
            for ri in range(len(ratios)):
                for ks in range(6):                 # knee 0..5
                    for env in ((0, 1) if (ts, ri, ks) == (60, 3, 2) else (0,)):
                        app.setp(pm, mode)
                        app.setp(penv, env)
                        app.setp(pthr, ts)
                        app.setp(pratio, ri)
                        app.setp(pknee, ks)
                        ins, outs = diag(app, "__ZN9Cdyngraph10setDynDiagEi", 0, N, 60.0)
                        curves.append({"case": f"{['COMP', 'EXP'][mode]} thr={app.getf(pthr):g} "
                                               f"ratio={ratios[ri]} knee={app.getf(pknee):g} env={env}",
                                       "mode": ["COMP", "EXP"][mode], "env": ["LIN", "LOG"][env],
                                       "params": {"thr": app.getf(pthr), "ratio": ratios[ri],
                                                  "knee": app.getf(pknee)},
                                       "out_db": [rnd(v, 3) for v in outs[::SUB]]})
    h = header(app, "dynamics static curve as drawn (Cdyngraph::setDynDiag); x = input dB, y = output dB")
    for k in ("freq_hz", "fs_display", "conventions"):
        h.pop(k)
    h["input_db"] = [rnd(v) for v in ins[::SUB]]
    h["conventions"] = ("input_db: the app's own pixel grid (i/N-1)*60 for N=1200 pixels, every 4th pixel exported (0.2 dB); out_db decoded from the "
                        "float y it stores, out = -(y-0.4)*60/N (exact inverse of its mapping)")
    h["curves"] = curves
    dump(out, "dyn-static.json", h)
    print(f"dyn-static: {len(curves)} curves")


def job_gate(app, out):
    gate = app.e.u64(app.strip(0) + 0x68)
    pm, pthr, prange = node_params(app, gate, ["mode", "thr", "range"])
    N = 1600
    curves = []
    for mode in range(5):
        for ts in (0, 40, 80, 120, 160):           # thr -80..0
            for rs in (0, 9, 19, 29, 39, 49, 57):  # range 3..60
                app.setp(pm, mode)
                app.setp(pthr, ts)
                app.setp(prange, rs)
                ins, outs = diag(app, "__ZN9Cdyngraph11setGateDiagEi", 0, N, 80.0)
                curves.append({"case": f"{GATE_MODES[mode]} thr={app.getf(pthr):g} range={app.getf(prange):g}",
                               "mode": GATE_MODES[mode],
                               "params": {"thr": app.getf(pthr), "range": app.getf(prange)},
                               "out_db": [rnd(v, 3) for v in outs[::SUB]]})
    h = header(app, "gate static curve as drawn (Cdyngraph::setGateDiag); x = input dB, y = output dB")
    for k in ("freq_hz", "fs_display", "conventions"):
        h.pop(k)
    h["input_db"] = [rnd(v) for v in ins[::SUB]]
    h["conventions"] = ("input_db: the app's own pixel grid (i/N-1)*80 for N=1600, every 4th pixel exported (0.2 dB); out = -(y-0.4)*80/N; "
                        "DUCK: x is the key level")
    h["curves"] = curves
    dump(out, "gate-static.json", h)
    print(f"gate-static: {len(curves)} curves")


def dump(out, name, obj):
    os.makedirs(out, exist_ok=True)
    with open(os.path.join(out, name), "w") as fh:
        json.dump(obj, fh, separators=(",", ":"))
        fh.write("\n")


JOBS = {"eq": job_eq, "xover": job_xover, "combined": job_combined, "lowcut": job_lowcut,
        "keyfilter": job_keyfilter, "dyn": job_dyn, "gate": job_gate}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", default=L.DEFAULT_APP)
    ap.add_argument("--out", default=os.path.join(HERE, "..", "..", "data", "reference-curves"))
    ap.add_argument("--only", default=",".join(JOBS))
    a = ap.parse_args()
    app = App(a.app)
    for j in a.only.split(","):
        JOBS[j](app, a.out)
    if app.e.unknown_calls:
        print("unstubbed imports called:", app.e.unknown_calls)


if __name__ == "__main__":
    main()
