"""Closed-form models of X32-Edit 4.4.1's EQ / filter / dynamics display laws (X007), stdlib only.

Recovered from the disassembly of eqHelper, CeqCurve::setCoeffs/setHpfCoeffs, CenvCurve::setCoeffs and
Cdyngraph::setDynDiag/setGateDiag, and checked against every curve in data/reference-curves/*.json:

    python3 tools/curve-extract/x32proto.py [--dir data/reference-curves]     # prints max deviations

All filters are analog prototypes discretised with the bilinear transform prewarped at the band frequency,
K = tan(pi f / fs). X32-Edit uses fs = 96000; DSP code can call these with its own fs (the console's real
discretisation is not visible in X32-Edit: see docs/research/reference-curves.md section 4).
Sections are returned as (b0, b1, b2, a1, a2) with a0 = 1.
"""
import argparse
import cmath
import json
import math
import os

SQ2 = math.sqrt(2.0)


def _sec2(K, num, den):
    """num/den = (c_s2, c_s1, c_s0) analog coefficients (s normalised to the band frequency)."""
    def poly(c):
        a, b, cc = c  # a s^2 + b s + c ; s -> (1/K)(1-z)/(1+z) multiplied through by K^2 (1+z)^2
        return (a + b * K + cc * K * K, 2 * (cc * K * K - a), a - b * K + cc * K * K)
    n, d = poly(num), poly(den)
    return (n[0] / d[0], n[1] / d[0], n[2] / d[0], d[1] / d[0], d[2] / d[0])


def _sec1(K, num, den):
    """First order: (c_s1, c_s0)."""
    def poly(c):
        a, b = c
        return (a + b * K, b * K - a)
    n, d = poly(num), poly(den)
    return (n[0] / d[0], n[1] / d[0], 0.0, d[1] / d[0], 0.0)


def kfac(f, fs):
    return math.tan(math.pi * f / fs)


# ---------------------------------------------------------------- EQ band types (eqHelper 16..21)
def eq_band(typ, f, g, q, fs=96000.0):
    K = kfac(f, fs)
    if typ == "LCut":                       # 2nd-order Butterworth HP; g, q ignored
        return [_sec2(K, (1, 0, 0), (1, SQ2, 1))]
    if typ == "HCut":                       # 2nd-order Butterworth LP; g, q ignored
        return [_sec2(K, (0, 0, 1), (1, SQ2, 1))]
    if typ == "PEQ":                        # constant-Q peaking (RBJ): (s^2 + s A/Q + 1)/(s^2 + s/(A Q) + 1)
        A = 10 ** (g / 40.0)
        return [_sec2(K, (1, A / q, 1), (1, 1 / (A * q), 1))]
    if typ == "VEQ":                        # boost: (s^2 + s G/Q + 1)/(s^2 + s/Q + 1); cut: inverse; G = 10^(|g|/20)
        G = 10 ** (abs(g) / 20.0)
        n, d = (1, G / q, 1), (1, 1 / q, 1)
        return [_sec2(K, n, d) if g >= 0 else _sec2(K, d, n)]
    if typ in ("LShv", "HShv"):             # 2nd-order shelf, Butterworth poles, q ignored; G = 10^(|g|/20)
        G = 10 ** (abs(g) / 20.0)
        r = math.sqrt(2 * G)
        n = (1, r, G) if typ == "LShv" else (G, r, 1)
        d = (1, SQ2, 1)
        return [_sec2(K, n, d) if g >= 0 else _sec2(K, d, n)]
    raise ValueError(typ)


# Crossover types of mtx/main eq/1 (high-pass) and eq/6 (low-pass); f is the band frequency, g/q ignored.
# (order, [(freq scale, Q or None for first order), ...]) for the low-pass; high-pass uses 1/scale.
XOVER = {
    "BU6": [(1.0, None)], "BU12": [(1.0, 1 / SQ2)], "BS12": [(1.0, 1 / math.sqrt(3))],
    "LR12": [(1.0, None), (1.0, None)], "BU18": [(1.0, None), (1.0, 1.0)],
    "BU24": [(1.0, 0.5411961), (1.0, 1.306563)], "LR24": [(1.0, 1 / SQ2), (1.0, 1 / SQ2)],
    "BS24": None,  # filled below from the app's constants
}


def xover(typ, f, highpass, fs=96000.0):
    if typ == "BS24":
        # Bessel 4th order, computed inline in setCoeffs; sections measured ~(1.0588 f, Q 0.5219/0.8055) and
        # (0.9444 f, Q 0.8055/0.5219) (lp/hp). Exact constants not reduced: use eq-xover.json's biquads.
        raise NotImplementedError("BS24")
    out = []
    for scale, Q in XOVER[typ]:
        K = kfac(f * scale, fs)
        if Q is None:
            out.append(_sec1(K, (1, 0), (1, 1)) if highpass else _sec1(K, (0, 1), (1, 1)))
        else:
            out.append(_sec2(K, (1, 0, 0), (1, 1 / Q, 1)) if highpass else _sec2(K, (0, 0, 1), (1, 1 / Q, 1)))
    return out


def lowcut(f, fs=96000.0):
    """Channel low cut as X32-Edit draws it: 4th-order Butterworth HP whatever /preamp/hpslope says."""
    K = kfac(f, fs)
    return [_sec2(K, (1, 0, 0), (1, 1 / 0.5411961, 1)), _sec2(K, (1, 0, 0), (1, 1 / 1.306563, 1))]


KEY_Q = {"1.0": 1.0, "2.0": 2.0, "3.0": 3.0, "5.0": 5.0, "10.0": 10.0}


def keyfilter(typ, f, fs=96000.0):
    K = kfac(f, fs)
    if typ == "LC6":
        return [_sec1(K, (1, 0), (1, 1))]
    if typ == "HC6":
        return [_sec1(K, (0, 1), (1, 1))]
    if typ == "LC12":
        return [_sec2(K, (1, 0, 0), (1, SQ2, 1))]
    if typ == "HC12":
        return [_sec2(K, (0, 0, 1), (1, SQ2, 1))]
    q = KEY_Q[typ]                          # band-pass, 0 dB peak: (s/Q)/(s^2 + s/Q + 1)
    return [_sec2(K, (0, 1 / q, 0), (1, 1 / q, 1))]


def mag_db(secs, f, fs=96000.0):
    z = cmath.exp(-2j * math.pi * f / fs)
    h = 1.0
    for b0, b1, b2, a1, a2 in secs:
        h *= (b0 + b1 * z + b2 * z * z) / (1 + a1 * z + a2 * z * z)
    return 20 * math.log10(abs(h)) if abs(h) > 0 else -999.0


# ---------------------------------------------------------------- dynamics (Cdyngraph::setDynDiag)
def dyn_out(mode, thr, ratio, knee, x):
    """Static curve, input x dB -> output dB. Note the mixed constants: thr/6 vs x/6.0206 (thr x1.0034)."""
    s = 1.0 if mode == "COMP" else -1.0
    u = s * (thr / 6.0 - x / 6.0206)        # > 0 below threshold for COMP
    c = -1.0 / (1.2 * knee) if knee > 0.1 else 1.0
    if u < -0.6 * knee:
        v = u
    else:
        v = 0.5 * (u * u * c + u - 0.3 * knee)
    if u >= 0.6 * knee:
        v = 0.0
    k = (1.0 / ratio - 1.0) if mode == "COMP" else (1.0 - ratio)
    return x - v * k * 6.0206


# ---------------------------------------------------------------- gate (Cdyngraph::setGateDiag)
def gate_out(mode, thr, rng, x):
    if mode == "DUCK":
        return x - rng if x >= thr else x
    if x >= thr:
        return x
    if mode == "GATE":
        return x - rng
    n = {"EXP2": 2, "EXP3": 3, "EXP4": 4}[mode]
    return max(thr + n * (x - thr), x - rng)


# ---------------------------------------------------------------- self-check against the JSON oracles
def check(d):
    rep = {}

    def upd(k, v):
        rep[k] = max(rep.get(k, 0.0), v)

    def cmp(name, secs, c, freqs):
        w = max(abs(mag_db(secs, f) - m) for f, m in zip(freqs, c["mag_db"]) if m > -120)
        upd(name, w)

    j = json.load(open(os.path.join(d, "eq-bands.json")))
    for c in j["curves"]:
        p = c["params"]
        cmp("eq-bands " + c["type"], eq_band(c["type"], p["f"], p["g"], p["q"]), c, j["freq_hz"])
    j = json.load(open(os.path.join(d, "eq-xover.json")))
    for c in j["curves"]:
        if c["type"] == "BS24":
            continue
        cmp("eq-xover " + c["type"], xover(c["type"], c["params"]["f"], c["band"] == 1), c, j["freq_hz"])
    j = json.load(open(os.path.join(d, "lowcut.json")))
    for c in j["curves"]:
        cmp("lowcut", lowcut(c["params"]["f"]), c, j["freq_hz"])
    j = json.load(open(os.path.join(d, "keyfilter.json")))
    for c in j["curves"]:
        cmp("keyfilter " + c["type"], keyfilter(c["type"], c["params"]["f"]), c, j["freq_hz"])
    j = json.load(open(os.path.join(d, "eq-combined.json")))
    for c in j["curves"]:
        secs = []
        types = {b["band"]: b["type"] for b in c["bands"]}
        for b in c["bands"]:
            f, g, q = b["params"]
            # mtx/main: a crossover type on eq/1 (eq/6) takes over eq/2's (eq/5's) section: X32-Edit then
            # never draws eq/2 (eq/5), whatever its settings (CeqCurve::setCoeffs returns early).
            if (b["band"] == 2 and types.get(1) in XOVER) or (b["band"] == 5 and types.get(6) in XOVER):
                continue
            if b["type"] in XOVER:
                if b["type"] == "BS24":
                    secs = None
                    break
                secs += xover(b["type"], f, b["band"] == 1)
            else:
                secs += eq_band(b["type"], f, g, q)
        if secs is not None:
            cmp("eq-combined", secs, c, j["freq_hz"])
    j = json.load(open(os.path.join(d, "dyn-static.json")))
    for c in j["curves"]:
        p = c["params"]
        w = max(abs(dyn_out(c["mode"], p["thr"], float(p["ratio"]), p["knee"], x) - y)
                for x, y in zip(j["input_db"], c["out_db"]))
        upd("dyn " + c["mode"], w)
    j = json.load(open(os.path.join(d, "gate-static.json")))
    for c in j["curves"]:
        p = c["params"]
        w = max(abs(gate_out(c["mode"], p["thr"], p["range"], x) - y) for x, y in zip(j["input_db"], c["out_db"]))
        upd("gate " + c["mode"], w)
    return rep


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    here = os.path.dirname(os.path.abspath(__file__))
    ap.add_argument("--dir", default=os.path.join(here, "..", "..", "data", "reference-curves"))
    a = ap.parse_args()
    for k, v in sorted(check(a.dir).items()):
        print(f"{k:24s} max |model - oracle| = {v:.2e} dB")
