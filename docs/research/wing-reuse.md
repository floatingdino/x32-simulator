# Wing Simulator reuse audit (X006)

Source audited: `/Users/sam/code/wing-simulator` @ `957b406` (read-only; MIT licence, same copyright holder, so
forking is unrestricted: keep the MIT notice and the `Forked from wing-simulator <crate> @ 957b406` line).
Method: every crate/module doc, dependency graph (`Cargo.toml`, `use` lines), line counts (`wc -l`, comments and
inline tests included), Wing research docs (`docs/research/models.md`, `dsp-reuse.md`), the 100 task files
(`backlog/tasks/T*.md`) and the merged X001 fork on `main` (`aa92111`). X32 FX list verified against the X32-Edit
4.4.1 binary in `fixtures/extracted/` (`strings`, both the 4-letter token table and the long-name table) and
pmaillot's `X32-Behringer` sources (`X32.c` `Sfxtyp1`/`Sfxtyp2`, `X32Fx.h`).

Verdicts: **fork** = copy + rename, at most constants change; **adapt** = keep structure/algorithms, change
X32-visible behaviour (listed); **rewrite** = Wing-specific, only the patterns carry over; **drop** = not needed.
Effort in agent-days (ad) for the port, *not* counting the X32 research it depends on.

## 1. Summary: top reuse opportunities

1. **The FX library.** Every one of the 61 X32 FX types has a Wing starting point; 51 map onto a Wing model of the same hardware or
   Behringer-native algorithm (7 near-direct, 44 parameter adaptations incl. 14 dual/M-S wrappers), 6 combos compose
   Wing models, 4 are new on Wing primitives (section 5). Wing's `models.md` says outright
   that `V-ROOM`, `V-REV`, `C5-CMB`, `ENHANCE`, `GATE`, `DUCK`, `COMP`, `EXP` and the STD EQ are the X32 lineage
   (`xseries_*` internal names). Estimated **~20 ad** for all 61 X32 types vs Wing's 13 FX tasks.
2. **The X32 native channel blocks already exist in Wing.** WING GATE/DUCK = `xseries_gate`/`xseries_ducker`,
   WING COMPRESSOR/EXPANDER = `xseries_comp`/`xseries_exp`, WING EQ = `xseries` (ch) / `xseries_bus`. The X32
   gate/dyn/EQ are the ancestors: `gate.rs`, `dynamics.rs`, `eq.rs` adapt rather than rewrite (X032-X034).
3. **The engine above the scheduler.** `params/` (control->RT pipeline, `ModelSlot` crossfading model host,
   `FaderGain`), `routing/swap.rs`, `routing/feedback.rs`, `meters.rs` (`LevelBank`), `rta.rs` ring, `probe.rs`
   are console-agnostic in design and ~4.5k lines; X001 did not fork them (see section 3).
4. **wing-model's store/queue/value.** `queue.rs` (Vyukov MPMC) forks as-is; `store.rs` (one `AtomicU32` per
   node, coalescing RT change queue, protocol hooks) adapts; `value.rs`'s fader law is **identical** to the X32's
   documented 4-segment, 1024-step fader law (`-90+480p / -70+160p / -50+80p / -30+40p`).
5. **Static-analysis tooling.** `tools/schema-extract/wingemu.py` (Unicorn arm64 harness, never runs the app
   natively) and `tools/curve-extract/` recovered Wing's whole parameter tree and the exact EQ/filter/dynamics/GEQ
   coefficient code from WING-Edit. X32-Edit 4.4.1 is a universal binary with an **arm64 slice**, and X005 found
   the X32 firmware fully encrypted, so this is the best (only) route to exact X32 EQ/dyn/FX laws.
6. **Apps.** wing-render (offline renderer, REAPER `.RPP` import, LUFS, perf suite, hardware verify kit), the
   daemon's audio/record/persist/control/probe modules, wing-diff and the Swift menu-bar app fork with renames;
   only the scene format, library and meter/RTA wire formats are X32-specific.

## 2. Inventory and verdicts per crate

Totals (`src/` incl. inline tests / `tests`+`benches`+`examples`): wing-blocks 48.9k / 6.5k, wing-engine 16.2k /
8.9k, wing-proto 6.0k / 2.6k, wing-model 4.0k / 0.5k, wing-dsp 3.5k / 0.3k, wing-hostio 3.6k / 0.7k, wing-shm
2.0k / 0.7k, wing-sim 8.2k / 4.2k, wing-render 5.2k / 1.0k, wing-diff 1.5k / 0.1k, WingSimMenu 1.9k Swift,
driver 3.5k C++.

### 2.1 wing-dsp (3,475 src) -> x32-dsp: fork (done by X001)

| Module | Lines | Verdict | Notes |
|---|---|---|---|
| biquad, bank, svf, delay, smooth, gain, detector, oversample, simd, denormal, lib | 3,475 | fork (done) | Console-agnostic. `oversample` (halfband 2x/4x) and `detector` are what the vintage comps/enhancers rely on. X030 adds X32-specific bits only if X004 finds them (VEQ prototype, true-peak, LUFS: LUFS already exists in wing-render `loudness.rs`, move it rather than rewrite). |

### 2.2 wing-shm (2,045) -> x32-shm: fork (done by X001)

`layout.rs` `SHM_NAME="/wingsim.audio.v1"`, magic `'WING'`, `CHANNELS=48` -> X32 name/magic/32. `segment`, `ring`,
`wake`, `clock`, `daemon`, `sim` as-is. Must stay byte-compatible with `driver/include/*_shm.h` (C++ static
asserts mirrored in `layout.rs` tests). 0 ad remaining.

### 2.3 wing-hostio (3,604) -> x32-hostio: fork (done by X001)

`bridge`, `config` (TOML route config), `control`, `ring`, `resampler` (own PI-controlled drift resampler, not
rubato: see dsp-reuse.md), `coreaudio/*`. Only coupling: `coreaudio/device.rs` uses `wing_engine::RawWorkgroup`, so
x32-hostio depends on x32-engine's `rt` module (fine; keep `rt.rs` in x32-engine). T027's fix for 512-frame DAW
buffers (fill drift, ±500 ppm swings) is in this code; do not regress it.

### 2.4 wing-engine (16,196 src, 8,888 tests/benches)

| Module | Lines | Verdict | X32 change / effort |
|---|---|---|---|
| `graph.rs` | 690 | fork (done, **hooks stripped**) | X001 removed `Processor::set_param(ParamMsg)` and `Processor::telemetry()`; see section 3. |
| `sched.rs`, `rt.rs`, `clock.rs`, `stats.rs`, `dummy.rs` | 1,143 | fork (done) | |
| `latency.rs` | 493 | fork (done) | `TapLine`, `LatencyPad`, `StripAlign`; the doc's model-latency table is Wing data. |
| `params/mod.rs`, `pipeline.rs`, `telemetry.rs` | 607 | **adapt, 1.5 ad** | Bounded per-cycle drain of the model's coalescing queue, selector-before-target ordering, scene recall over several cycles (30k changes in 40 ms with no xrun). Console-agnostic except `wing_model::{Desc, ParamStore, RtConsumer, Schema}` types: port once x32-model has the same API. X32 "model selectors" are only `/fx/N/type` (+ gate/dyn mode, EQ band type), so the mirror logic simplifies. |
| `params/map.rs` | 350 | adapt, 0.5 ad | node -> (graph node, block, param) tables; X32 has ~10k nodes vs 43k. |
| `params/strip.rs` | 1,213 | adapt, 1 ad | `ModelSlot` (preallocated models, 5 ms crossfaded swaps, on/mix/gain wrapper, slot latency) and `FaderGain` fork; `ParamStrip` (Wing test host) is rebound to X32 paths. |
| `params/std_models.rs` | 128 | adapt | glue `Box<dyn Model>` -> `RtModel`. |
| `channel.rs` | 1,431 | adapt, 3 ad | X32 strip: preamp/trim -> HPF -> gate -> (dyn, EQ in `dyn/pos` PRE/POST order) -> insert (`insert/pos` PRE/POST) vs Wing's 24 `proc` permutations of G/E/D/I, LC/HC/tool filter, PRE EQ. Stereo-pair processing must become mono strips + stereo links (X32 channels are mono; link pairs odd/even). Key filter, key-listen and telemetry plumbing carry over. |
| `mix/law.rs` | 393 | fork, 0.2 ad | 2x2 gain matrix + block-rate ramps. Pan law: verify X32 (X004). |
| `mix/nodes.rs` | 908 | adapt, 1.5 ad | input-strip node and summing node; X32 tap points (IN, PRE EQ, POST EQ, PRE fader, POST, sub-group) differ. |
| `mix/build.rs` | 626 | rewrite, 2 ad | X32 topology: 32 ch + 8 aux + 8 stereo FX returns -> 16 mix busses, LR, M/C (LCR), 6 matrices; FX 1-4 fed from busses/inserts. |
| `mix/logic.rs` | 671 | adapt, 1 ad | DCA (8, X32), mute groups (6), solo. Wing doc already cites "X32 semantics [I]" for DCA level summing; X32 DCA mute semantics and `/config/solo/exclusive` must be checked (Wing T03F/T083 got these wrong first). Membership from bitmasks (`/ch/01/grp/dca`, `mute`) instead of `#Dn` tags. |
| `mix/keys.rs` | 463 | adapt, 0.5 ad | one-block-late key bank (any source, cycles allowed) carries over; X32 `keysrc` is one int enum (OFF, In 1-32, Aux, FX returns, busses). |
| `mix/monitor.rs` | 749 | adapt, 1 ad | X32 solo bus, monitor/phones level, dim, mono, talkback A/B, solo delay, oscillator; no monitor EQ/limiter. |
| `mix/strip.rs` | 702 | adapt, 1 ad | bus/main/mtx strip: X32 has EQ 6-band + dyn (no gate) + insert, no Ins2/trim/out delay chain of Wing. |
| `mix/mod.rs` | 227 | adapt | |
| `routing/swap.rs` | 207 | **fork** | lock-free table hand-over (Mailbox); generic. |
| `routing/feedback.rs` | 174 | **fork** | one-block-late re-input taps; generic. |
| `routing/addr.rs`, `table.rs` | 1,391 | rewrite, 2.5 ad | X32 address space: local 1-32, AES50 A/B 1-48, card 1-32, aux in 1-6, talkback, user in/out patch, `/config/routing/{IN,AES50A,AES50B,CARD,OUT,PLAY}` 8-channel blocks. Same "resolved table built off-RT" design. |
| `routing/nodes.rs` | 369 | adapt, 0.5 ad | input router / output router / oscillator nodes. |
| `fx.rs` | 960 | adapt, 3 ad | Keep `FxSlot` (one preallocated instance per type, index+crossfade swap), FX SEND legs, latency-follows-loaded-model (T05U). Rewrite slot ownership: X32 FX 1-4 are send/return (`/fx/N/source/l|r` from INS, MIX1-16, M/C, LR) with dedicated FX-return strips, inserts select mono legs `FX1L..FX8R`/`AUX1-6`, FX 5-8 insert-only with a restricted type list. |
| `meters.rs` | 569 | adapt, 1 ad | `LevelBank` (atomic fetch-max, swap on read) forks; layout and words become X32 `/meters/0..16` banks; needs RMS too if X32 meters report it (X002). Depends on `wing_blocks::meter` laws (rewrite). |
| `rta.rs` | 745 | adapt, 0.5 ad | lock-free tap ring + non-RT filter-bank analyser; band count/spacing to X32's RTA meter bank (X002/X039). |
| `probe.rs` | 542 | **fork** | model-slot capture + linear-FIR residual analysis (T088's "live path vs tested path" tool). Cheap insurance; port with X035. |
| tests: `param_audit.rs` | 1,263 | adapt | drives *every* model parameter through store -> pipeline -> strip -> slot and asserts an audible/ measurable effect (T081). Adopt from the first DSP task, not after a user bug. |

### 2.5 wing-model (3,968 src)

| Module | Lines | Verdict | X32 change / effort |
|---|---|---|---|
| `queue.rs` | 162 | fork as-is | used by the store's RT change queue and by engine telemetry. |
| `store.rs` | 691 | adapt, 1.5 ad | atomics per node, active descriptor per node, string table, path lookup, change queue + broadcast hooks. X32: path index by OSC address, no hashes, "model switch" only for `/fx/N/type` (the `/fx/N/par/01..64` slots change meaning per type, exactly Wing's per-model descriptor mechanism). |
| `value.rs` | 730 | adapt, 1 ad | fader law identical to X32; lin/log tapers reusable. X32 specifics: every OSC float is the normalised 0..1 position quantised to the node's step count; enums by index; `.scn` text uses engineering text (`-oo`, `+0.0`, `2k50`, `ON/OFF`). |
| `schema.rs` | 783 | adapt, 1 ad | generated-blob loader idea carries over; X003 produces the X32 tree. |
| `snapshot.rs` | 765 | rewrite, 2 ad | `.snap` JSON -> X32 `.scn` line format (`/ch/01/mix ON -10.0 ON +0 OFF -oo`, positional node values); round-trip and unknown-line preservation tests carry over as patterns. |
| `json.rs` | 347 | drop | `.scn` is text (keep available if status JSON needs it; serde_json is already a dep elsewhere). |
| `hash.rs` | 83 | drop | WING node hash. |
| `migrate.rs` | 358 | drop | fw 1.x->3.x. (X32 has `.scn` version lines `#2.7#`/`#4.0#`; X011 decides whether anything migrates.) |

### 2.6 wing-proto (6,003 src)

| Module | Lines | Verdict | X32 change / effort |
|---|---|---|---|
| `osc/codec.rs` | 230 | fork as-is | OSC 1.0 `i f s b`, no bundles, permissive tags. Verify whether X32-Edit ever sends bundles (X002). |
| `osc/server.rs` | 245 | adapt, 0.5 ad | UDP socket + receive thread + event-push thread; becomes the main server on **UDP 10023** with per-client `/xremote` (10 s renew) and meter subscriptions. |
| `osc/service.rs` | 1,039 | rewrite (pattern reuse ~40 %), 3 ad | socket-free protocol logic + replay tests is the right shape; X32 grammar (`/ch/01/mix/fader`, `/node`, `/`, `/info`, `/xinfo`, `/status`, `/xremote`, `/meters`, `/batchsubscribe`, `/formatsubscribe`, `/renew`, `/subscribe`, `/unsubscribe`, `/-show`, `/-libs`, `/-action`, `/-stat`, `/-prefs`, `/copy`, `/load`, `/save`, `/delete`) is different. |
| `server/meters.rs` | 687 | adapt, 1 ad | `MeterBank` + 50 ms streamer + "one report per client" lesson (T086) carry over; X32 meter blobs are `/meters/N` with a length-prefixed little-endian float array. |
| `server/mod.rs` (Hub fan-out) | 483 | adapt, 0.5 ad | change fan-out to subscribed clients via store hook; echo-to-setter policy must be decided from X002 captures (Wing got it wrong first, T083). |
| `server/library.rs` | 103 | rewrite | X32 shows/scenes/snippets/cues/presets (X015). |
| `discovery.rs` | 397 | rewrite small, 0.3 ad | X32 has no separate discovery port: `/xinfo` / `/status` on 10023. Keep "answer with the local address routed toward the prober" logic. |
| `nrp/*`, `server/session.rs`, `defs.rs`, `values.rs` | 2,300 | drop | WING native binary protocol (and the only libwing-derived, Apache-2.0 code). |

### 2.7 wing-blocks (48,927 src)

Framework and standard blocks:

| Module | Lines | Verdict | X32 change / effort |
|---|---|---|---|
| `model.rs` | 675 | adapt, 1 ad | `Model` trait, `ModelRegistry`, `StubModel` (whole catalog selectable on day 1), factory. Replace Wing catalogs by the 61 X32 FX types; add a generic **Dual** wrapper (two instances, A/B parameter halves, L->A R->B) and **M/S** wrapper for `FAC1M`. |
| `std_models.rs` | 783 | adapt | thin adapters; slot numbers become X32 positions. |
| `gate.rs` | 844 | adapt, 1.5 ad | X32 modes EXP2/EXP3/EXP4/GATE/DUCK (Wing: ratio 1:1.5..1:4/gate + separate DUCK model); X32 ranges (hold 0.02-2000 ms, rel 5-4000 ms), key filter types LC6/LC12/HC6/HC12/BP 1.0..10.0. Same `xseries` lineage. |
| `dynamics.rs` | 1,120 | adapt, 1.5 ad | COMP/EXP, PEAK/RMS, LIN/LOG env, knee 0-5, auto time, mix, makeup: same parameter set as X32 (`xseries_comp`). X32 ratio list 1.1..100 (12 steps). Laws must be re-derived for X32 (X32-Edit curves) rather than assumed identical. |
| `eq.rs` | 1,659 | adapt, 2 ad | X32 ch 4 bands with types LCut/LShv/PEQ/VEQ/HShv/HCut, bus/mtx/main 6 bands; **VEQ** (vintage peaking) is new. Gain ±15, freq 20-20k, Q 10..0.3. |
| `filter.rs` | 536 | adapt, 0.5 ad | X32 channel low cut only (`/preamp/hpon`, `hpf` 20-400 Hz, `hpslope` 12/18/24). |
| `input.rs` | 364 | adapt, 0.5 ad | trim/gain, polarity, delay (X32 `/ch/NN/delay` 0.3-500 ms). Drop M/ST/M-S source modes. |
| `sidechain.rs` | 333 | adapt, 0.3 ad | key filter on the detector. No `dynxo` crossover on X32. |
| `meter.rs` | 277 | rewrite | WING meter-word laws. |
| `fidelity.rs` | 658 | fork, 0.3 ad | magnitude response / static curve / time constants harness; reference-file format renamed. |
| `wingcoef/` | 2,846 | rewrite (keep as reference) | line-by-line ports of WING-Edit's coefficient code. X32 needs its own from X32-Edit (section 6); the Orfanidis PEQ, Massberg LP, bilinear-at-4x designs are likely shared lineage, so diff against it. |

Model families (`models/`), Wing-only unless section 5 maps them:

| File(s) | Lines | Wing models | X32 use |
|---|---|---|---|
| `fx_reverb/{core,hall,room,chamber,plate,ambi,concert,mod}` | 2,201 | HALL ROOM CHAMBER CONCERT AMBI PLATE V-PLATE | HALL, ROOM, CHAM, AMBI, PLAT, RPLT (CONCERT, V-PLATE unused) |
| `fx_reverb/vintage.rs` (+tests) | 1,094 | V-ROOM V-REV | **VRM, VREV (same units)** |
| `fx_reverb/special.rs` (+tests) | 1,451 | GATED REVERSE DEL/REV SHIMMER | GATE, RVRS; DEL/REV as pattern for D/RV |
| `fx_reverb/vss3.rs`, `spring.rs` | 1,239 | VSS3 SPRING | none |
| `fx_delay.rs` | 2,387 | ST-DL TAP-DL TAPE-DL OILCAN BBD-DL | DLY (ST-DL), 3TAP/4TAP (from ST-DL/TAP-DL primitives) |
| `fx_mod.rs` (+tests) | 3,206 | DIMCRS CHORUS FLANGER PHASER ROTARY PANNER MOOD | **all 7 map**: DIMC CRS FLNG PHAS ROTA PAN FILT |
| `fx_pitch.rs` (+tests) | 2,485 | PITCH D-PITCH DOUBLE PCORR SUB | PIT, PIT2, SUB |
| `fx_eqdyn/*` | 3,129 | GEQ PIA LIMITER DE-S2 DEQ3 C5-CMB SPKMAN + FX EQs | GEQ/GEQ2, TEQ/TEQ2 (GEQ `TRU` mode), LIM, DES/DES2, CMB/CMB2 |
| `fx_enhance.rs` | 2,491 | ENHANCE EXCITER P-BASS SUB-M V-IMG TAPE | ENH, EXC; V-IMG partly for IMG/EDI |
| `fx_amp.rs` (+tests) | 2,674 | RACKAMP UKROCK ANGEL JAZZC DELUXE BODY | AMP (= RACKAMP, SansAmp knobs) |
| `fx_strip.rs` | 797 | *EVEN* *SOUL* *VINTAGE* *BUS* *MASTER* EXT | composition pattern for X32 combo FX (D/RV, CR/R, ...) |
| `comp_opto.rs` | 1,486 | LA L100 F670 BLISS | LEC (LA), FAC/FAC1M/FAC2 (F670) |
| `comp_fet.rs` | 1,496 | 76LA NSTR | ULC (76LA) |
| `dyn_special.rs` (+tests) | 1,882 | WAVE RIDE WARM | WAVD (WAVE); WARM as basis for DRV |
| `eq_alt/pulsar.rs` + `prims.rs`/`tables.rs` | 1,206 | PULSAR (EQP-1A + MEQ-5) | P1A/P1A2 (EQP-1A half), PQ5/PQ5S (MEQ-5 half) |
| `filter_tool.rs` | 419 | TILT MAX AP1 AP2 | SON (= MAX, BBE Sonic Maximizer) |
| `comp_vca`, `comp_console`, `comp_multi`, `dyn_eq`, `gate_vintage`, `pse`, rest of `eq_alt` | ~9.4k | B160..LMT, ONEC, 3CMP, DEQ/DEQ2, E88/9000G/D241G, PSE/CMB, SOUL/E88/E84/F110/MACH4/PIA | **none** (X32 channel dynamics/EQ are not model-selectable) |

Roughly 22k of the 41k model lines map to X32; ~19k (vintage console comps/gates, alt EQs, other amps, tape/
oilcan/BBD delays, VSS3/spring/shimmer, pitch-fix/doubler, speaker manager, channel strips) have no X32 counterpart.

### 2.8 Apps

| App / module | Lines | Verdict | X32 change / effort |
|---|---|---|---|
| wing-sim `audio/{driver,hostio,workgroup,stats,mod}` | 1,765 | fork/adapt, 1 ad | attach/reattach to driver shm, RT driver thread, own `os_workgroup_interval`, host bridges. Channel counts. |
| wing-sim `audio/console.rs` | 430 | adapt | the graph build + pipeline + feeds; X32 graph. |
| wing-sim `control.rs`, `persist.rs`, `record.rs`, `wav.rs`, `probe.rs` | 2,204 | fork | status.json + control.sock for the menu app, atomic writes/autosave, record/bounce, WAV I/O, probe. |
| wing-sim `meters.rs`, `rta.rs` | 1,119 | rewrite/adapt | X32 meter blobs; the RTA "in use" logic is WING-Edit-specific (T084), X32-Edit's equivalent unknown. |
| wing-sim `library.rs`, `ab.rs` | 1,460 | adapt, 1.5 ad | X32 show/scene/snippet library; A/B as `.scn` diff apply. |
| wing-sim `main.rs` | 1,178 | adapt | CLI; port flags incl. T089 `--no-discovery`/private ports from day 1. |
| wing-sim `examples/soak.rs` | 1,712 | fork | 8 h soak harness (X061). |
| `apps/build_info.rs` | - | fork | git commit + build time in every binary (T087 stale-binary fix). |
| wing-render (all) | 5,220 | fork/adapt, 2 ad | `render`, `inputs`, `rpp` (REAPER import), `loudness`, `perf` fork; `verify/*` (hardware kit) adapts to `.scn` scene generation. Note wing-render depends on wing-sim **as a library** (same `Console` code path, bit-identical renders): keep that split. |
| wing-diff `lib.rs` | 831 | adapt, 1 ad | per-strip grouping/labels on X32 tree + `.scn`. |
| wing-diff `record.rs`, `wing-record-setup` | 603 | adapt | recording-kit scene generation (X32: card routing blocks). |
| WingSimMenu (Swift) | 1,958 | fork, 1 ad | rename, bundle id, paths; HostIOConfig/ControlClient/DaemonStatus are format-compatible. |

### 2.9 Driver and tools

| Item | Lines | Verdict | Notes |
|---|---|---|---|
| `driver/` (libASPL HAL plugin, MIT via pinned FetchContent v3.1.2) | 3,519 | fork (X020) | device name, UID, bundle id, shm name, 32x32, `WINGSIM_CONFIG` env; must coexist with an installed Wing Simulator. |
| `tools/backlog.py`, `merge-union.py` | 29 | fork (done) | already in X32 `tools/`. |
| `tools/schema-extract/{wingemu,extract,gen_model}.py` | ~1.9k | adapt (X003/X004) | Unicorn + LIEF Mach-O emulation harness; `wingemu.Emu` is generic arm64. |
| `tools/curve-extract/*` | 1,405 | adapt | runs the app's own `parchg` coefficient functions in the emulator and records what they post; needs X32-Edit symbol/function discovery first. |
| `tools/firmware-extract/wingfw_lz4.py` | 111 | drop | X005 wrote `dcp_update.py`; X32 payloads are encrypted. |
| `tools/protocol-probe/` | 229 | adapt | `fake_wing.py` -> fake X32 for capture replay. |
| `tools/verify-hardware/` | 72 + wing-verify | adapt | gen kit -> recall scenes -> play `suite.wav` into card in 1 -> record card out -> `compare` aligns on a pilot burst and checks FR/level/GR/time constants against tolerances, `--update-doc` writes VERIFY-ON-HARDWARE.md. X32: X-USB card, `.scn` scenes. |
| `tools/dist/*` | 467 | adapt (X063) | `make dist`, pinned one-line installers. |
| `data/schema`, `data/reference-curves`, `data/calibration`, `data/firmware` | - | drop | WING data; X32 equivalents from X003/X004. |

## 3. The X001 boundary (merged as `dcc5b62`)

X001 forked x32-dsp, x32-shm, x32-hostio and x32-engine `{graph, sched, rt, clock, stats, dummy, latency}` and left
the rest for later tasks. **Confirmed** for dsp/shm/hostio and for not forking the Wing mix graph, routing tables,
FX rack and meter layout (all X32-specific). **Challenged** on three points:

1. **`Processor` lost its parameter/telemetry hooks.** Wing's `graph.rs` declares `fn set_param(&mut self,
   &params::ParamMsg)` and `fn telemetry(&mut self, &mut TelemetryWriter)` (default no-ops); X001's fork removed
   them (graph.rs 690 -> 682 lines) because they pull in `params`. X03A will have to re-add them to a trait every
   processor implements, after X021/X035 have written processors against the bare trait. Cheaper now: restore
   the two default methods with `ParamMsg` (13 lines) and `params/telemetry.rs` (89 lines, needs `BoundedQueue`,
   i.e. `queue.rs`, 162 lines, moved into x32-engine or x32-model).
2. **Generic RT plumbing was left behind.** `routing/swap.rs` (lock-free table hand-over), `routing/feedback.rs`
   (one-block re-input taps), `params/strip.rs` `ModelSlot`/`FaderGain`, `meters.rs` `LevelBank` and `probe.rs`
   contain nothing WING-specific in their mechanism. Recommend they be forked by the tasks that first need them
   (X021 for swap/feedback, X03A for pipeline/ModelSlot, X039 for LevelBank, X035 for probe) **as forks**, not
   rewritten; the task files should say so.
3. **wing-model `queue.rs` and `value.rs` fader law** are console-agnostic and should be forked by X010 rather
   than re-derived.

## 4. X32 native blocks vs Wing standard blocks

| X32 block | Wing source | Same lineage? | Verdict |
|---|---|---|---|
| Preamp trim/gain, polarity, delay | `input.rs` | generic | adapt |
| Channel low cut (12/18/24) | `filter.rs` (LC 6/12/18/24) | similar | adapt |
| Gate EXP2/3/4, GATE, DUCK + key filter | `gate.rs` GATE/DUCK (`xseries_gate`, `xseries_ducker`) | yes (Wing doc: "X32 / WING native") | adapt |
| Dynamics COMP/EXP, PEAK/RMS, LIN/LOG, knee, auto, mix, filter, pos | `dynamics.rs` (`xseries_comp/_exp`) | yes | adapt |
| 4-band ch EQ, 6-band bus EQ (LCut LShv PEQ VEQ HShv HCut) | `eq.rs` (`xseries`, `xseries_bus`) | yes, X32 has VEQ, Wing has tilt/PRE EQ | adapt + VEQ |
| Fader law, pan, sends, DCA, mute groups | `value.rs`, `mix/law.rs`, `mix/logic.rs` | fader law identical | adapt |
| Automixer (X/Y) | `fx.rs` AUTO_X/AUTO_Y insert | likely (Wing implements a gain-sharing automix as a channel post-insert mode) | adapt (X03B) |
| Monitor / solo / talkback / oscillator | `mix/monitor.rs`, `routing/nodes.rs` Oscillators | similar | adapt |

## 5. X32 FX types -> Wing models

The 61 types in X32 enum order (`/fx/N/type` index; tokens and long names from X32-Edit 4.4.1 and pmaillot
`X32.c`; pmaillot's two files disagree on the order of some stereo/dual pairs, so **X003 must take the index order
from X32-Edit**). FX 1-4 offer all 61; FX 5-8 offer 34 insert types per pmaillot `Sfxtyp2` (GEQ2..DRV plus PHAS,
FILT, PAN, SUB; no reverbs/delays/chorus/flanger/pitch/combos and, per that list, no CMB/CMB2: verify).
"Dual" = two independent mono processors with separate A/B parameters; Wing has no dual models, so every dual type
is the stereo model inside a generic Dual wrapper (model.rs, 0.5 ad once).

Reference hardware: from Wing `models.md` where it names the unit, otherwise [H] = hypothesis for X004 to confirm
(the X32 manuals avoid trade names).

| # | Token | X32 name | Reference | Wing model (file) | Verdict | ad |
|---|---|---|---|---|---|---|
| 0 | HALL | Hall Reverb | algorithmic hall (Lexicon/TC-style) [H] | HALL (`fx_reverb/hall.rs` + `core.rs`) | adapt params | 0.5 |
| 1 | AMBI | Ambience | short ambience [H] | AMBI (`ambi.rs`) | adapt | 0.3 |
| 2 | RPLT | Rich Plate Reverb | Lexicon 224/480-style plate [H] | PLATE (`plate.rs`) | adapt (16 params) | 0.4 |
| 3 | ROOM | Room Reverb | Lexicon 480L/224 room | ROOM (`room.rs`) | adapt | 0.3 |
| 4 | CHAM | Chamber Reverb | Lexicon-style chamber | CHAMBER (`chamber.rs`) | adapt | 0.3 |
| 5 | PLAT | Plate Reverb | plate [H] | PLATE | adapt | 0.3 |
| 6 | VREV | Vintage Reverb | EMT 250 (Wing doc: "X32 Vintage Reverb") | V-REV (`vintage.rs`) | **near-direct** | 0.3 |
| 7 | VRM | Vintage Room | Quantec QRS (Wing doc: "X32 Vintage Room") | V-ROOM (`vintage.rs`) | **near-direct** | 0.3 |
| 8 | GATE | Gated Reverb | AMS RMX16 nonlin | GATED (`special.rs`) | adapt | 0.3 |
| 9 | RVRS | Reverse Reverb | AMS RMX16 reverse | REVERSE (`special.rs`) | adapt | 0.3 |
| 10 | DLY | Stereo Delay | generic | ST-DL (`fx_delay.rs`) | adapt (mode ST/X/M, factors, offset) | 0.5 |
| 11 | 3TAP | 3-Tap Delay | generic | ST-DL/TAP-DL primitives | new on primitives | 0.5 |
| 12 | 4TAP | Rhythm Delay | generic | ST-DL/TAP-DL primitives | new on primitives | 0.5 |
| 13 | CRS | Stereo Chorus | generic | CHORUS (`fx_mod.rs` `ModDelay`) | adapt | 0.3 |
| 14 | FLNG | Stereo Flanger | generic | FLANGER (`ModDelay`) | adapt | 0.3 |
| 15 | PHAS | Stereo Phaser | phaser with envelope | PHASER | adapt | 0.3 |
| 16 | DIMC | Dimensional Chorus | Roland SDD-320 Dimension D | DIMCRS | near-direct | 0.2 |
| 17 | FILT | Mood Filter | Mu-Tron-style env/LFO filter | MOOD | adapt | 0.3 |
| 18 | ROTA | Rotary Speaker | Leslie | ROTARY | adapt | 0.3 |
| 19 | PAN | Tremolo/Panner | generic | PANNER | adapt | 0.2 |
| 20 | SUB | Sub Octaver | Boss OC-2-style [H] | SUB (`fx_pitch.rs`) | adapt (X32 has no "Sub Monster"; Wing SUB-M is a different model) | 0.3 |
| 21 | D/RV | Delay + Chamber | combo | ST-DL + CHAMBER (compose like `fx_strip.rs`; cf. DEL/REV) | compose | 0.4 |
| 22 | CR/R | Chorus + Chamber | combo | CHORUS + CHAMBER | compose | 0.3 |
| 23 | FL/R | Flanger + Chamber | combo | FLANGER + CHAMBER | compose | 0.3 |
| 24 | D/CR | Delay + Chorus | combo | ST-DL + CHORUS | compose | 0.3 |
| 25 | D/FL | Delay + Flanger | combo | ST-DL + FLANGER | compose | 0.3 |
| 26 | MODD | Modulation Delay | delay + chorus + reverb [H] | ST-DL + ModDelay + core | compose | 0.5 |
| 27 | GEQ2 | Dual Graphic EQ | 31-band GEQ | GEQ `STD` (`fx_eqdyn/geq.rs`) + Dual | adapt (verify X32 Q law) | 0.3 |
| 28 | GEQ | Stereo Graphic EQ | " | GEQ `STD` | adapt | 0.2 |
| 29 | TEQ2 | Dual TruEQ | true-response GEQ | GEQ `TRU` + Dual | adapt | 0.2 |
| 30 | TEQ | Stereo TruEQ | " | GEQ `TRU` | adapt | 0.2 |
| 31 | DES2 | Dual DeEsser | SPL De-Esser | DE-S2 (`fx_eqdyn/deesser.rs`) + Dual | adapt | 0.3 |
| 32 | DES | Stereo DeEsser | SPL De-Esser | DE-S2 | adapt | 0.3 |
| 33 | P1A | Stereo Xtec EQ1 | Pultec EQP-1A | PULSAR EQP-1A half (`eq_alt/pulsar.rs`) | adapt (split) | 0.4 |
| 34 | P1A2 | Dual Xtec EQ1 | " | " + Dual | adapt | 0.1 |
| 35 | PQ5 | Stereo Xtec EQ5 | Pultec MEQ-5 | PULSAR MEQ-5 half | adapt (split) | 0.3 |
| 36 | PQ5S | Dual Xtec EQ5 | " | " + Dual | adapt | 0.1 |
| 37 | WAVD | Wave Designer | SPL Transient Designer | WAVE (`dyn_special.rs`) | near-direct | 0.3 |
| 38 | LIM | Precision Limiter | look-ahead brickwall | LIMITER (`fx_eqdyn/limiter.rs`) | adapt | 0.3 |
| 39 | CMB | Stereo Combinator | 5-band multiband (Wing doc: "X32 Combinator") | C5-CMB (`combinator.rs`) | **near-direct** | 0.3 |
| 40 | CMB2 | Dual Combinator | " | C5-CMB + Dual | adapt | 0.1 |
| 41 | FAC | Stereo Fair Compressor | Fairchild 670 | F670 (`comp_opto.rs`) | adapt (X32 adds out gain/balance) | 0.5 |
| 42 | FAC1M | M/S Fair Compressor | Fairchild 670 Lat/Vert | F670 + M/S wrapper | adapt | 0.3 |
| 43 | FAC2 | Dual Fair Compressor | " | F670 + Dual | adapt | 0.1 |
| 44 | LEC | Stereo Leisure Compressor | Teletronix LA-2A | LA (`comp_opto.rs`) | adapt (comp/limit switch) | 0.4 |
| 45 | LEC2 | Dual Leisure Compressor | " | LA + Dual | adapt | 0.1 |
| 46 | ULC | Stereo Ultimo Compressor | UREI 1176 | 76LA (`comp_fet.rs`) | adapt (ratio incl. all-buttons) | 0.4 |
| 47 | ULC2 | Dual Ultimo Compressor | " | 76LA + Dual | adapt | 0.1 |
| 48 | ENH2 | Dual Enhancer | Behringer/X32 enhancer (Wing doc) | ENHANCE (`fx_enhance.rs`) + Dual | adapt | 0.1 |
| 49 | ENH | Stereo Enhancer | " | ENHANCE | near-direct | 0.3 |
| 50 | EXC2 | Dual Exciter | Aphex Aural Exciter | EXCITER + Dual | adapt | 0.1 |
| 51 | EXC | Stereo Exciter | " | EXCITER | adapt | 0.3 |
| 52 | IMG | Stereo Imager | M/S imager + shelf [H] | V-IMG (`fx_enhance.rs`) parts | new on primitives | 0.5 |
| 53 | EDI | Edison EX1 | stereo-field/M-S processor [H] | V-IMG parts | new on primitives | 0.5 |
| 54 | SON | Sound Maxer | BBE Sonic Maximizer | MAX (`filter_tool.rs`) | **near-direct** | 0.3 |
| 55 | AMP2 | Dual Guitar Amp | SansAmp PSA-1-style (preamp/buzz/punch/crunch/drive knobs) [H] | RACKAMP (`fx_amp.rs`) + Dual | adapt | 0.1 |
| 56 | AMP | Stereo Guitar Amp | " | RACKAMP | adapt | 0.5 |
| 57 | DRV2 | Dual Tube Stage | tube preamp [H] | WARM (`dyn_special.rs`) shaper + Dual | adapt | 0.1 |
| 58 | DRV | Stereo Tube Stage | " | WARM shaper + `fx_enhance` ADAA + EQ | adapt | 0.6 |
| 59 | PIT2 | Dual Pitch Shifter | H3000-style | D-PITCH (`fx_pitch.rs`) | adapt | 0.3 |
| 60 | PIT | Stereo Pitch Shifter | generic | PITCH | adapt | 0.3 |

Tally: near-direct 7, adapt 44 (incl. 14 dual/M-S variants that are wrapper-only), compose 6, new on primitives
4, **no X32 type without a usable Wing starting point**. Sum ≈ 18.5 ad + 1 ad framework (Dual/M-S wrappers, X32
type catalogue, stub registration). "adapt" mostly means: X32 parameter list (`/fx/N/par/01..`), ranges/tapers,
defaults and the X32 control mapping, plus re-measurement once X004/X32-Edit extraction provide references.

Suggested X041 family split (follows Wing's split, each family one task + one `pub mod` line):
reverbs (0-9, ~3.5 ad), delays (10-12, 1.5), modulation (13-20, 2.2), combos (21-26, 2.1),
GEQ/TEQ (27-30, 0.9), de-esser/limiter/wave/combinator (31-32, 37-40, 1.6), vintage EQ (33-36, 0.9),
vintage comps (41-47, 1.9), enhancer/exciter/imager/edison/sound maxer (48-54, 2.2), amp/tube (55-58, 1.3),
pitch (59-60, 0.6).

## 6. How the Wing coordinator worked, and lessons to carry over

Process (all already mirrored in X32's backlog/README.md except where noted):
- One task file per task with YAML header; `tools/backlog.py --ready`; `backlog/BACKLOG.md` index regenerated by
  the coordinator; branch `task/<ID>` in a worktree; agent ends at `review`, coordinator merges.
- Research first (T002-T00B), then epics (T040-T043, T051) decomposed into **families** after the catalogue was
  known. Each family adds exactly one `pub mod` line, one registration line per model and its own `[[bench]]`
  block, so `tools/merge-union.py` resolves parallel merges mechanically; real-code conflicts go back to the
  agent. **Add the `[[bench]]`/registration convention to X32 backlog/README.md before X041 is decomposed.**
- Every model is a `StubModel` (pass-through, `todo()` names the owning task) until implemented, so the whole
  catalogue is selectable from day 1 and the protocol/scene work is not blocked on DSP.
- User bug reports became `BUG:` tasks (T03F, T03G, T080-T088) with the daemon log saved in `scratch/` as evidence;
  every fix had a failing test first. Milestone notes in `docs/milestones/`, assumptions tagged [I]/[H] in code and
  collected in `docs/VERIFY-ON-HARDWARE.md`, measured by the verify-hardware kit (`wing-verify gen|compare`,
  quick tier 13 scenes / ~20 min, full 36).

Gotchas from the Wing task logs worth designing in from the start:
1. **Keep `make check` fast from day 1** (T074: it reached > 1 h). `opt-level = 2` for the DSP-heavy crates in
   dev; full-grid fidelity, long drift sims and 30 s+ model tests behind `#[ignore = "slow: ..."]`.
2. **Never bind the real control port in tests** (T089: a smoke test on "private" ports still answered the user's
   WING-Edit via discovery). X32: every test/example/harness on an ephemeral port, `--no-discovery`-style flag.
3. **Embed commit + build time in every binary** and have the menu app warn on a stale bundled daemon (T087).
4. **Test the live path, not just the block** (T081/T085/T088): a parameter-audit test that drives every model
   parameter through store -> pipeline -> strip -> slot; a `probe` command to capture what a live slot does; watch
   for double dry/wet (a block's own `mix` plus the slot's).
5. **Editor quirks are protocol, not cosmetics**: echo-to-setter (WING-Edit redraws mutes only from the console's
   reply, T083), additive vs exclusive solo depending on who pressed it (T083), physical-pot nodes the editor cannot
   set (monitor level, T03F), meter re-definition storms when the server streams superseded reports (T086), "RTA
   in use" checks against console-owned nodes (T084). Capture real X32-Edit sessions (X002) and replay them in tests.
6. **DCA mute semantics** were wrong on the first try (T03F: user-confirmed on hardware). Get X32's from a real
   console or the manual before X038.
7. **FX slot latency follows the loaded model** (T05U), and tests must derive slot latency from the registry,
   never hard-code it.
8. **RT benches**: RT-policy threads running flat out get throttled (T022), so hot benches run without RT policy;
   per-worker `unpark` is a syscall per worker, use spin-then-park.
9. **Numerics**: f32 TDF-II biquads lose > 0.01 dB in the deep stopband of LF high-passes (< 35 Hz), use f64
   cascades there (T03C); values read back from an editor's printed text carry 1-ulp errors.
10. **Host bridge**: large DAW buffers (512 frames) broke the drift controller's fill estimate (T027): fixed in the
    forked hostio; keep its simulated-drift tests in `make check`.
11. **Static analysis only**: Wing never executed WING-Edit natively or attached a debugger; the Unicorn harness
    loaded the arm64 slice and stubbed imports. Same rule for X32-Edit.

## 7. Proposed follow-ups (not done here)

- X001 follow-up (or X021/X03A acceptance criterion): restore `Processor::set_param` / `telemetry` default hooks,
  fork `params/{mod,telemetry}.rs` + `queue.rs`, and note in X021/X03A/X039/X035 that `routing/swap.rs`,
  `routing/feedback.rs`, `params/pipeline.rs`, `params/strip.rs` (`ModelSlot`, `FaderGain`), `meters.rs`
  (`LevelBank`) and `probe.rs` are to be forked, not rewritten.
- New research task: port `wingemu.py`/`curve-extract` to X32-Edit 4.4.1 (arm64 slice) to recover the parameter
  tree with tapers (feeds X003) and X32-Edit's EQ/GEQ/dyn curve code (feeds X032-X034 and the GEQ/TEQ family).
- backlog/README.md: add the Wing family-merge convention (one `pub mod`, one registration line, separate
  `[[bench]]`), the registry-derived latency rule, and the "no test binds 10023" rule.
- X041 decomposition along section 5's family split; X040 to include the Dual and M/S wrappers.
- Confirm the FX 5-8 type list (CMB/CMB2 presence) and the stereo/dual index order from X32-Edit (X003).
