# X32-Edit reference curves (X007)

Output: `data/reference-curves/*.json` (7 files, about 9 MB), produced by `tools/curve-extract/x32curves.py`
(helpers in `x32curvelib.py`, on top of X003's `tools/schema-extract/x32emu.py` and `x32tree.py`). Closed-form
models of every law, checked against all of those files: `tools/curve-extract/x32proto.py` (stdlib only).
Source: X32-Edit 4.4.1, arm64 slice (sha256 of the universal binary in each file's `source`). The app was only
emulated function by function in Unicorn. It was never run natively, debugged or modified on disk. Unicorn, LIEF
and capstone are dev-only (GPL) and never part of `make dist`.

## TL;DR

- X32-Edit draws EQ, low-cut and key-filter curves from **double-precision biquads computed by the GUI itself**
  (`eqHelper`, `CeqCurve::setCoeffs/setHpfCoeffs`, `CenvCurve::setCoeffs`). These are bilinear designs of analog
  prototypes, prewarped at the band frequency, **at a fixed display rate of fs = 96 kHz** (`K = tan(pi f/96000)`,
  evaluated at `w = 2 pi f/96000`). They are not the console's 48 kHz DSP coefficients. The console's coefficient
  code is SHARC firmware, which is encrypted (X005).
- So the curves are **display approximations, but exact prototypes**. Each one identifies the filter topology, the
  Q definition, the gain law, the shelf law and the slope family exactly. Below about a quarter of the display rate
  they are within about 0.1 dB of the analog prototype. They say nothing about how the console discretises near
  its own Nyquist frequency (§4).
- Recovered laws (all verified, max error 5e-5 dB, which is the JSON rounding; `x32proto.py`):
  - **PEQ**: constant-Q (RBJ) peaking: `(s² + s·A/Q + 1)/(s² + s/(A·Q) + 1)`, `A = 10^(g/40)`.
  - **VEQ**: the "vintage" asymmetric peak. Boost is `(s² + s·G/Q + 1)/(s² + s/Q + 1)` and cut is its inverse,
    with `G = 10^(|g|/20)`. The pole Q stays fixed for boost, so the bell widens with gain.
  - **LShv/HShv**: 2nd-order shelf with Butterworth poles, `(s² + √(2G)·s + G)/(s² + √2·s + 1)` for a low shelf
    and the mirror for a high shelf. Cut is the inverse. **q is ignored.**
  - **LCut/HCut** (EQ band): 2nd-order Butterworth, 12 dB/oct. **g and q are ignored.**
  - **mtx/main eq/1, eq/6 crossover types** BU6/BU12/BS12/LR12/BU18/BU24/BS24/LR24. eq/1 is a high-pass and eq/6
    a low-pass. g and q are ignored. The 18/24 dB types use a second section, which **takes over eq/2's (eq/5's)
    slot**: X32-Edit then does not draw eq/2 (eq/5) at all.
  - **Channel low cut** (`/preamp/hpf`): X32-Edit always draws a **4th-order Butterworth (24 dB/oct)**, whatever
    `/preamp/hpslope` (12/18/24) says. `setHpfCoeffs` takes no slope. This is a display shortcut, not console
    behaviour.
  - **Key filter** (gate/dyn `filter/type`): LC6/HC6 are 1st order, LC12/HC12 are 2nd-order Butterworth, and
    "1.0".."10.0" are a 0 dB-peak band-pass with that Q.
  - **Dynamics** (`Cdyngraph::setDynDiag`): the same law as Wing's `xseries_comp/exp`, including the mixed
    constants `thr/6` versus `in/6.0206`, so the effective threshold is `thr·1.0034`, and a quadratic knee
    1.2·knee "bits" wide. `env` LIN/LOG and `det` do not change the static curve.
  - **Gate** (`setGateDiag`): EXPn means `out = max(thr + n·(in−thr), in − range)` below threshold, with n = 2, 3
    or 4. GATE means `in − range` below threshold. DUCK means `in − range` at or above threshold. `range` maxes out
    at 60 dB (no "infinite" step, unlike Wing).
- **GEQ/TEQ: no curve exists in X32-Edit.** `Cfxgeq::paint` draws only the fader frame and the RTA image. The GEQ
  FX family needs another oracle (§5).

## 1. Functions and conventions (arm64, X32-Edit 4.4.1)

| function | address | role |
|---|---|---|
| `eqHelper(double* c, int type, float f, float g, float q, int)` | 0x100318124 | 30 filter designs. Types 16..29 write the display layout `(b2, b0, b1, A2, A1)`. Types 0..15 are the same designs in another layout (unused by drawing). 16 LCut, 17 LShv, 18 PEQ, 19 VEQ, 20 HShv, 21 HCut, 22/23 1st/2nd-order HP, 26/27 1st/2nd-order LP |
| `CeqCurve::setCoeffs(int strip, int band, int type, float f, g, q)` | 0x1003437f0 | `scftypes` maps the band type: 0..5 → eqHelper 16..21. For strip ≥ 32 and type ≥ 6 (crossover) it builds the sections inline. Coefficients go to `this+0xe8+0x28·slot`. Band 6 (index 5) uses slot 4 (and 5). Early return for band index 1 or 4 when eq/1 or eq/6 has type > 5 |
| `CeqCurve::setHpfCoeffs(int, int, float f)` | 0x100343cf0 | channel low cut: two Butterworth HP sections (Q 0.5412, 1.3066) in slots 8 and 9 |
| `CeqCurve::paint` | 0x100341a20 | for each pixel x: `f = 20·1000^(x/width)`, `w = 2πf/96000`, `∏ |H_k|²` over slots [0,4) (strip ≤ 47) or [0,6), `10·log10` → y. With flags == 2, curve 0 draws the low-cut slots |
| `CenvCurve::setCoeffs(int type, float f)` / `paint` | 0x10034177c / 0x100341248 | key-filter section at `+0xe8`, the same evaluation |
| `Cdyngraph::setDynDiag(int strip)` / `setGateDiag(int strip)` | 0x10030367c / 0x100303928 | read the strip's dyn/gate Cparams through `_root`, and fill one float y per pixel at `+0x100` |

Strip index (`_root+0x50` array): 0-31 ch, 32-39 auxin, 40-47 fxrtn, 48-63 bus, 64-69 mtx, 70 main/st, 71 main/m.
Section evaluation in `paint`: numerator `b0 + b1 z⁻¹ + b2 z⁻²`, denominator `1 − A1 z⁻¹ − A2 z⁻²`. All in
double. sin/cos come from `__sincos_stret` and `cos 2w = 1 − 2 sin²w`. The JSON exports `[b0, b1, b2, a1, a2]`
with `a = −A` (`a0 = 1`).

## 2. Method

1. `x32curves.App` builds the app's own parameter tree (X003's `x32tree.Tree`, `Croot::C2`) and writes it to the
   `_root` global (0x10107c0d0), which `setCoeffs` and `set*Diag` dereference. GUI side effects are patched to
   `ret` in emulator memory only: `Component::internalRepaintUnchecked`, `Graphics::fillAll/setColour/drawLine/
   strokePath`, `Path::lineTo`. `x32curvelib.CurveEmu` adds `tan`, `tanf`, `sqrt` and `log10f` to X003's libm
   stubs by wrapping the hook, so `x32emu.py` itself is unchanged.
2. Parameter values are always the real Cparams' values. We write the int step and call `Cparam::getFloat`, so
   for example f step 113 gives 990.900 Hz, exactly what the app passes from `ChannelEq::calc_eqgraph`.
3. EQ: a zeroed `CeqCurve` block gets the fields its constructor sets (identity sections, the coefficient pointers
   at +0x1d8, dB range 30, width/height). Then `setCoeffs`/`setHpfCoeffs` run, and the sections are read back.
4. **Paint check:** we run `CeqCurve::paint` (or `CenvCurve::paint`) itself and hook its `__sincos_stret` and
   `log` call sites to capture `(w, ∏|H|²)` for every pixel. Our re-evaluation of the traced sections must match.
   The worst case over all 3,092 filter curves is **6.4e-9 dB**, so the exported biquads are exactly what is drawn.
5. Dyn/gate: a fake `Cdyngraph` with width = height = N. `setDynDiag` stores `y = (out_reduction − in)·N/60 +
   0.4`. We invert that exactly: `out = −(y − 0.4)·60/N` (80 for the gate). The input grid is the app's
   `(i/N − 1)·60`.
6. `x32proto.py` holds the closed-form laws read from the disassembly. It reproduces every exported curve
   (table below). Reruns of `x32curves.py` are byte-identical.

Reproduce (about 3 min):
```
python3 -m venv VENV && VENV/bin/pip install unicorn capstone lief
VENV/bin/python -I tools/curve-extract/x32curves.py [--app fixtures/extracted/X32-Edit.app] [--only eq,xover,...]
python3 tools/curve-extract/x32proto.py        # model vs oracle, stdlib only
```

## 3. Files, format, coverage

Common header: `format: x32-reference-curves/1`, `source`, `fs_display: 96000`, `freq_hz` (1/12 octave, 20 Hz to
20.48 kHz, 121 points), `conventions`. Filter curves have `case`, `type`, `steps` (int steps of the Cparams),
`params` (float32 values as `getFloat` returns them), `biquads`, `mag_db` (0.0001 dB), `phase_deg` and
`check_max_dev_db` (the paint check). Dyn and gate files use a shared `input_db[]` and per-curve `out_db[]`.

| file | content | grid | curves | x32proto max dev |
|---|---|---|---|---|
| `eq-bands.json` | one band, all 6 types (identical code for ch/auxin/fxrtn/bus/mtx/main bands). `q_dependent` flags | f 11 steps (20 Hz–20 kHz) × g −15…+15 in 3 dB × q 8 steps (10…0.3) for PEQ/VEQ; shelves 2 q, cuts 2 q to prove independence | 2244 | 5.5e-5 |
| `eq-xover.json` | mtx/01 and main/st eq/1 (HP) and eq/6 (LP), 8 types, `sections_used` | 11 f × 2 (g,q) pairs | 704 | 5.2e-5 (BS24 from biquads only) |
| `eq-combined.json` | whole EQ as `paint` cascades it: ch, auxin (4 bands), bus, mtx (6 bands, incl. crossover types) | 24 random settings | 24 | 5.2e-5 |
| `lowcut.json` | `/ch/NN/preamp/hpf` as drawn | 21 f steps 20–400 Hz | 21 | 5.2e-5 |
| `keyfilter.json` | gate/dyn `filter` 9 types | 11 f | 99 | 5.3e-5 |
| `dyn-static.json` | COMP/EXP × thr {−60,−45,−30,−15,0} × 12 ratios × knee 0–5 (+ env LOG once) | input −60…0 dB, 0.2 dB | 722 | 1.0e-3 (3-decimal rounding) |
| `gate-static.json` | EXP2/3/4, GATE, DUCK × thr {−80,−60,−40,−20,0} × 7 ranges 3–60 | input −80…0 dB, 0.2 dB | 175 | 3e-14 |

Sanity values: PEQ +12 dB, Q 3.72 at 632 Hz gives +12.000 at f and +0.47 dB one octave up, while VEQ gives +1.59.
A shelf at +6 dB is +3.96 dB at f (|H|² = (G²+1)/2). LCut/HCut and BU* are −3.01 dB at f and LR* −6.02 dB. BS12 is −4.77 dB at f
(Q = 1/√3, not −3 dB normalised). BS24's sections are (1.0588·f, Q 0.5219) and (0.9444·f, Q 0.8055) for the LP,
mirrored for the HP. The key band-pass Q=10 is −23.5 dB one octave away.

## 4. What the curves are worth for fidelity

- **Exact:** topology and order of every band and filter type, the Q and gain definitions (PEQ constant-Q vs VEQ
  asymmetric, shelf gain = DC/HF asymptote with Butterworth poles), which parameters each type ignores (shelves
  ignore q, cuts ignore g/q, crossovers ignore g/q), the crossover slot sharing on mtx/main, the key-filter
  family, and the complete static dyn/gate laws. These match Wing's `xseries` laws where Wing documents the X32
  lineage (comp knee, threshold constant 1/6 vs 1/6.0206).
- **Approximate:** the discretisation. X32-Edit designs and evaluates at 96 kHz, which is within about 0.1 dB of
  the analog prototype for bands centred up to about 5 kHz. The console runs at 48/44.1 kHz. A prewarped bilinear
  design at 48 kHz matches at f, but cramps above it. Example: PEQ +12 dB Q2 at 10 kHz is +2.98 dB at 15 kHz on the
  96 kHz display, +1.58 dB with 48 kHz bilinear and +3.49 dB analog. With HShv +12 at 10 kHz, at 15 kHz the display
  shows 11.39 dB and 48 kHz bilinear gives 11.73 dB. Whether the X32 DSP uses plain bilinear, a matched-z or
  Nyquist-corrected design is **not determinable from X32-Edit** (encrypted firmware, X005). It needs a hardware
  measurement (verify-hardware kit, X06x).
- **Not console behaviour:** the channel low cut is always drawn at 24 dB/oct. The console honours
  `hpslope` 12/18/24; the natural assumption is Butterworth of that order (`x32proto.lowcut` generalises
  trivially), tagged [H].
- **Dynamics:** static curves only. The display has no attack, hold, release, detector or auto behaviour. The time
  constants live in the firmware.

**How DSP tasks use them (X031-X034):** (1) implement the prototypes from `x32proto.py` (or the formulas above),
discretised at the engine's fs. (2) As the test oracle, design the same block at fs = 96000 and compare its
magnitude with `mag_db` (or the `biquads`) to < 0.01 dB everywhere. That proves the prototype and parameter
mapping exactly. (3) At 48 kHz, compare with the oracle below about fs/8 (6 kHz) to < 0.1 dB, or re-evaluate
`x32proto` at 48 kHz for a tight check of the chosen discretisation. Use `steps` to drive the block from the same
int steps (`x32.json` tapers), so the parameter path is tested too. Dyn/gate blocks: compare the static gain
computer (`out_db` vs `input_db`) to < 0.01 dB. Respect the 1.0034 threshold factor, which is [I] from X32-Edit
and needs checking on hardware.

## 5. Gaps and proposed follow-ups

- **GEQ/TEQ (FX)**: X32-Edit has no response curve (`Cfxgeq` has no eqHelper or biquad code, and `fxparcfg_GEQ/TEQ`
  is only the parameter definition). Candidate oracle: Wing's `fx_parchg_geq` (Q = 4.32·10^(|g|/40) per band; TRU
  with neighbour compensation), which is lineage-plausible but unverified for X32. Better: measure a console.
  X041a: `hqpeq` divides that Q by 10^(|g|/40) (wing-simulator `wingcoef::peq`), so the WING GEQ is constant-Q
  4.32 (1/3 octave) and TRU constant-Q 2.069; the X32 model now uses that (models/geq).
- Console discretisation near Nyquist and the low-cut slopes 12/18 need hardware measurement.
- BS24 exact constants are only in `eq-xover.json`'s biquads (the setCoeffs inline code was not reduced to closed
  form).
- When eq/1 (eq/6) is a 1-section crossover type (BU6/BU12/BS12), X32-Edit still skips eq/2 (eq/5) and leaves that
  slot's previous coefficients in place, which is a display glitch. Whether the console really disables eq/2
  (eq/5) in that case is [H] (hardware check).
- `eqHelper` types 0..15 (the alternate layout) and 24/25 (fault in emulation) are unused by any drawing path.
