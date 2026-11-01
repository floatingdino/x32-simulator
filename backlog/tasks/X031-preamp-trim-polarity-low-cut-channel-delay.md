---
id: X031
title: Preamp/trim, polarity, low cut, channel delay
stage: S3
status: done
owner: agent-X031-X032
depends: [X030, X004, X007]
branch: task/X031-X032
---

## Goal
Headamp gain/trim per source, polarity, phantom flag (no-op), low cut (X32 slope/shape per X004), channel delay 0.3–500 ms.

## Context
See docs/ARCHITECTURE.md and backlog/README.md. Reference implementation for the equivalent Wing task:
/Users/sam/code/wing-simulator (backlog/tasks, docs/research) — read-only.

## Acceptance criteria
- [ ] FR within 0.1 dB of spec
- [ ] bench

## Log
- 2026-11-01 coordinator: created.
- 2026-11-01 coordinator (from X007, docs/research/reference-curves.md §4): low cut: X32-Edit always draws 24 dB/oct BW (display shortcut); implement hpslope 12/18/24 per models.md; oracle data/reference-curves/lowcut.json.
- 2026-11-01 agent-X031-X032: started (worktree .claude/worktrees/x031-x032, branch task/X031-X032; X031+X032 on one branch). Plan: crates/x32-blocks input.rs, lowcut.rs, gate.rs, key.rs (key bank + key filter, shared with X034).
- 2026-11-01 agent-X031-X032: done, status review (branch task/X031-X032, shared with X032).
  Files: crates/x32-blocks/src/input.rs (InputBlock = Slot::Input: headamp gain + trim + polarity folded into one
  5 ms-smoothed linear gain, phantom ignored, channel delay 0.3-500 ms with 3rd-order Lagrange reads and 20 ms
  cross-fade on time/on changes, low cut, publishes its output as the strip's key), src/lowcut.rs (Butterworth HP
  order 2/3/4 for hpslope 12/18/24, f64 sections, 20 ms log-freq glide recomputed every 16 samples, 5 ms on/off
  cross-fade), Cargo.toml (deps x32-dsp/-engine/-model, dev serde_json, [[bench]] input_gate), lib.rs (pub mod
  lines), tests/oracle_input_gate.rs, benches/input_gate.rs. Param numbers: `input::param` (HEADAMP_GAIN 0, TRIM 1,
  INVERT 2, HP_ON 3, HP_SLOPE 4, HPF 5, DELAY_ON 6, DELAY_TIME 7, PHANTOM 8); `input::map_param(schema, ParamId)`
  maps /ch/xx/preamp, /ch/xx/delay, /auxin/xx/preamp, /mtx/xx/preamp, /headamp/NNN; `input::value_f32(Value)`.
  Constructors: `InputBlock::new(InputConfig::channel(fs) | plain(fs, channels), Option<KeyOut>)`.
  Results: low cut vs lowcut.json at 96 kHz 5.2e-5 dB (= JSON rounding); 48 kHz <= 6 kHz 6.0e-3 dB; 12/18/24 at
  48 kHz vs analog Butterworth 7.9e-3 dB; real block (set_param path) measured with sines at 48 kHz within 0.025 dB
  of spec (criterion 0.1 dB). Delay exact (impulse at 480 / 24000 samples), cross-fade click-free. Zero-alloc
  (tests/no_alloc_input_gate.rs: standalone + 1500 parallel console cycles with param bursts). Bench (M-series,
  64 smp): gain only 45 ns, low cut 24 dB 191 ns (gliding 286 ns), full ch (gain+pol+delay+LC24) 397 ns.
  `make check-full` passes; clippy clean on x86_64-unknown-linux-gnu.
  Decisions [I]: delay inside the Input slot (IN/LC tap and gate key include it; signal-flow Q2); headamp gain is
  sent by the control layer to every strip fed by that headamp (0 dB for card/digital sources) - X023/X03A wire it;
  12/18 dB as Butterworth order 2/3 (X007: X32-Edit draws only 24).
  Proposed follow-ups: hardware check of 12/18 dB slopes and the delay position (verify-hardware kit); X03A to
  route model changes through `input::map_param` + the factory to build InputBlock per strip (KeyOut from
  `key::source_index`).
- 2026-11-01 coordinator: merged (additive lib.rs/Cargo.toml union; make check passes).
