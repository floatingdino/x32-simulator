# DSP reuse and licensing (X006)

Carries over wing-simulator `docs/research/dsp-reuse.md` (T007) @ `957b406`, records what the Wing project actually
ended up using, closes its open **(verify)** items, and adds the X32-specific third-party resources. Licences were
checked on 2026-11-01 via the GitHub API (`gh api repos/<r>` `.license` and the LICENSE/README text) unless noted.

Rule (unchanged from Wing): the simulator may be distributed, so **only MIT/BSD/Apache/ISC/0BSD/public-domain code
may be vendored or depended on**; GPL/LGPL code and code with **no licence** (= all rights reserved) is
**reference-only**: read for behaviour/algorithm, reimplement, never copy. Facts (protocol addresses, parameter
names/ranges, enum spellings, measured curves) are not copyrightable and may be recorded from any source; prose,
tables-as-layout and code may not be copied from non-permissive sources. Static analysis of X32-Edit follows the
Wing precedent: emulate, never execute natively, never redistribute the binary.

## 1. What wing-simulator actually used (and X32 inherits)

| Item | Licence | Where | X32 verdict |
|---|---|---|---|
| wing-simulator itself | MIT (same copyright holder) | all forked crates | fork freely; keep the MIT notice and `Forked from wing-simulator <crate> @ 957b406` per crate/module doc |
| libASPL v3.1.2 (gavv/libASPL) | MIT (verified) | driver/, pinned FetchContent | keep (X020) |
| libwing 1.0.5 (Danny Dulai) | Apache-2.0 | wing-proto `nrp/*` + NOTICE | **not needed**: X32 has no native binary protocol; drop with `nrp/` |
| Unicorn engine | GPL-2.0 (verified) | tools/schema-extract, curve-extract (Python, dev-only) | OK as a **local analysis tool**: not linked into or shipped with any product binary; keep it out of `make dist` |
| LIEF | Apache-2.0 (verified) | same tools | OK |
| Rust crates: libc, socket2, serde, serde_json, toml; dev: criterion | MIT/Apache-2.0 | workspace | keep |
| Third-party DSP code | none | - | Wing vendored **no** DSP library. Every block is own code; module docs cite papers/articles only (e.g. Signalsmith's ADC 2021 reverb talk, MIT example, as a design reference in `fx_reverb/core.rs`; Dattorro/Orfanidis/Massberg papers). The host resampler is own code too (`wing-hostio/src/resampler.rs` explains why not rubato: rubato's fixed-chunk API needs an extra FIFO for the IO-callback's variable pull). |

Consequence: everything forked from Wing is clean MIT; X32 starts with **no third-party DSP licence obligations**.
Keep it that way unless a family task justifies a dependency (then add `THIRD_PARTY_LICENSES` + a CI check).

## 2. Wing library inventory: verdicts carried over, (verify) items closed

| Library | Licence (status) | Verdict for X32 |
|---|---|---|
| biquad, fundsp, dasp (Rust) | MIT/Apache-2.0 | allowed; not needed (x32-dsp covers it) |
| rubato (HEnquist/rubato) | MIT or Apache-2.0 (verified, dual) | allowed; superseded by own resampler |
| cpal, coreaudio-rs | Apache-2.0 / MIT-Apache | allowed; not used (own CoreAudio HAL code in x32-hostio) |
| Airwindows (airwindows/airwindows) | MIT (verified) | allowed; algorithm ideas for saturation/console colour (Tube Stage, Exciter) |
| DaisySP (electro-smith/DaisySP) | MIT (verified; LGPL modules live in the separate DaisySP-LGPL repo, e.g. ReverbSc) | allowed (main repo only) |
| Signalsmith DSP (`Signalsmith-Audio/dsp`) | MIT (verified, was "verify") | allowed |
| Signalsmith Stretch | MIT (verified, was "verify") | allowed; Wing rejected it for pitch (tens of ms latency); X32 PIT/PIT2 reuse Wing's own low-latency shifter |
| chowdsp_utils | **per-module** licences (verified: README says each module has its own licence; non-module code GPL-3) | check the specific module's licence before use; assume GPL unless the module says BSD |
| Faust libraries (grame-cncm/faustlibraries) | per-file headers (repo has a `licenses` folder, no single SPDX) | audit each `.lib` header; generated code exception does not cover LGPL `.lib` sources |
| Neural Amp Modeler Core | MIT (verified, was "verify") | allowed but unnecessary (X32 Guitar Amp is a simple SansAmp-style amp; Wing's grey-box `fx_amp.rs` covers it) |
| r8brain-free-src | MIT | allowed (offline resampling, if ever needed) |
| libsamplerate | BSD-2 | allowed |
| Freeverb | public domain | allowed |
| Dattorro plate (JAES 1997) | algorithm (paper) | free to implement |
| Zita-rev1, Dragonfly, MVerb, Rubber Band, Surge XT, Vital, CHOW plugins, Guitarix | GPL/LGPL | reference only |

Mapping of block families to algorithms: unchanged from Wing's T007 table, but superseded in practice by the
Wing models themselves; for X32 the source of every FX and channel block is the Wing model named in
`docs/research/wing-reuse.md` section 5, not a third-party library.

## 3. X32-specific third-party resources

| Resource | Licence / status | Verdict | Use |
|---|---|---|---|
| pmaillot/X32-Behringer (GitHub, C; `X32_Command`, `X32.c` **X32 emulator**, `X32Fx.h`, scene/preset tools) | **GPL-3.0-or-later** (README: "All software, pictures & documentation Copyright (C) 2013-2021 Patrick-Gilles Maillot", GPL v3 or later; repo has no SPDX file) | **reference only**, never copy code or tables verbatim | behavioural reference for `/xremote`, `/node` text replies, `/meters` blobs and the FX type lists; the emulator is protocol-only ("no sound"). Facts extracted (e.g. FX tokens, FX5-8 type list) are re-derived and cross-checked against X32-Edit. Note `X32.c` and `X32Fx.h` disagree on the order of stereo/dual FX pairs: take order from X32-Edit. |
| "Unofficial X32/M32 OSC Remote Protocol" (P.-G. Maillot, PDF, his website) | copyright P.-G. Maillot; licence statement not verified here (the GitHub README places his documentation under the same copyright/GPL notice) | **facts only** (addresses, types, ranges, enum spellings); do not copy text or tables into the repo; cite it | main written protocol reference for X002/X003, cross-checked with X32-Edit captures |
| Behringer/Music Tribe X32 user manual, X32 effects documentation, Behringer X32 OSC remote protocol PDF | copyright Music Tribe | facts only; never commit the PDFs | parameter semantics, FX descriptions, signal flow (X004) |
| X32-Edit 4.4.1 (fixtures, gitignored) | proprietary | static analysis only (emulated arm64 slice, Wing `wingemu.py` precedent); never committed or executed natively | parameter tree, enum tables, curve/coefficient code |
| X32 firmware 4.15 (fixtures, gitignored) | proprietary; payloads encrypted (X005) | metadata only (X005); no key recovery | library names, model inventory |
| OpenMixerProject/OpenX32 + OpenMixerControl (replacement Linux firmware for X32/M32, incl. own SHARC DSP code `dsp/`) | GPL-3.0 (verified) | reference only | hardware facts (DSP/FPGA/AES50 architecture); its DSP is a clean reimplementation, **not** the stock X32 algorithms, so it is not a fidelity source |
| corecoding/ShadowConsole (Python X32 emulator for X32-Edit/X32-Mix + REAPER) | **no licence** (all rights reserved); also redistributes an `X32-OSC.pdf` | reference only, do not copy | closest prior art to this project's control side; useful to compare behaviour against X32-Edit |
| bitfocus/companion-module-behringer-x32 (TypeScript) | MIT (verified) | allowed with notice | cross-check OSC paths and choice lists (`src/choices.ts`) |
| suhock/X32Client (C#) | MIT (verified) | allowed | client-side OSC reference |
| JoueBien/X32-OSC-Workbench | Apache-2.0 | allowed | OSC test tool |
| lucaelin/scnplot (`.scn` plotting) | MIT (verified) | allowed | `.scn` parsing cross-check (X011) |
| tjoracoder/python-x32 | no licence | reference only | |
| PatternAgents/M32_X32_MixerTools | GPL-3.0 (verified) | reference only | |
| mamarguerat/mixo (X32 routing tool) | GPL-3.0 | reference only | routing semantics |
| onyx-and-iris/xair-api-python | MIT | allowed | X-Air (XR18) dialect, not X32; low value |
| `x32scene` (PyPI; claims all 61 FX types mapped parameter by parameter) | **unknown** (PyPI page blocked automated fetch) | treat as reference only until verified | possible FX parameter-table cross-check for X003 |

Open-source emulations of the X32's own effects: **none found** (GitHub searches "x32 reverb", "x32 effects
plugin", "behringer x32 fx emulation", "x32 emulator" on 2026-11-01 returned only control-side projects). The Wing
models remain the only code that emulates the same reference units (wing-reuse.md section 5).

## 4. Rules for X32 tasks

1. No new third-party code without a licence check recorded in the task Log; permissive only.
2. pmaillot/ShadowConsole/OpenX32/python-x32 code is never pasted, translated line-by-line or used as test
   vectors verbatim; derive tables independently (X32-Edit, captures, manuals) and use these projects to cross-check.
3. Wing-forked files keep their origin line; when a Wing file cites a paper or MIT example, keep the citation.
4. Tools that use GPL components (Unicorn) stay dev-only under `tools/`, never in `make dist` outputs.

## Sources

- wing-simulator `docs/research/dsp-reuse.md`, `crates/wing-proto/NOTICE`, `driver/CMakeLists.txt`, module docs (@ 957b406)
- [pmaillot/X32-Behringer](https://github.com/pmaillot/X32-Behringer) (README copyright section, `X32.c`, `X32Fx.h`)
- [OpenMixerProject/OpenX32](https://github.com/OpenMixerProject/OpenX32), [OpenMixerControl](https://github.com/OpenMixerProject/OpenMixerControl)
- [corecoding/ShadowConsole](https://github.com/corecoding/ShadowConsole)
- [bitfocus/companion-module-behringer-x32](https://github.com/bitfocus/companion-module-behringer-x32), [suhock/X32Client](https://github.com/suhock/X32Client), [lucaelin/scnplot](https://github.com/lucaelin/scnplot)
- [x32scene on PyPI](https://pypi.org/project/x32scene/) (not readable by the fetch tool)
- Licence checks: Signalsmith-Audio/dsp, signalsmith-stretch, Chowdhury-DSP/chowdsp_utils, grame-cncm/faustlibraries,
  sdatkinson/NeuralAmpModelerCore, airwindows/airwindows, electro-smith/DaisySP, gavv/libASPL, HEnquist/rubato,
  unicorn-engine/unicorn, lief-project/LIEF (GitHub API)
