# X32 I/O routing (X023)

Status: implemented in `crates/x32-engine/src/routing/` (2026-11-01). Facts and evidence tags as in
`docs/research/signal-flow.md` (X004) sections 2 and 8; value lists from `data/schema/x32.json`.

## Pipeline

```
 control thread                                   RT (engine levels)
 ParamStore (x32-model)                            L0 InputRouter: every external -> ch 1-32, aux 1-8
   -> RoutingControl::config  (RoutingConfig)       L1 input strips ... L4 matrices / FX 1-4
   -> RoutingTable::resolve   (RoutingTable)        L5 OutputRouter: router inputs -> 170 outputs
   -> TableSender::publish  ==swap.rs==>  TableReader in each router (adopted at block start)
```

- `RoutingControl::refresh(&store)` re-reads ~600 parameters (atomic loads), resolves and publishes only when
  the config changed; `RoutingControl::affects(ParamId)` says whether a change needs a refresh. Until a table is
  published the console runs `RoutingTable::passthrough` (the X021 skeleton: ch n <- card n, card out n <- ch n POST,
  local 1/2/3 <- main L/R, M/C POST), so the daemon behaves as before until X03A/X012 wire the store.
- Externals (engine inputs, `topology::EXT_*`): card in 1-32 (DAW), aux jacks 1-6 + USB player L/R, FX 1L..4R
  returns (previous block), local in 1-32, AES50-A 1-48, AES50-B 1-48, talkback int/ext, bus 1-16 POST (previous
  block). Everything but card in and the FX returns is silence unless a caller writes it:
  `Console::input_mut(Phys)` is the test-signal hook.
- **Back edges**: a channel/aux source `Bus 01-16` reads the bus-feedback external (bus POST copied after every
  cycle in `Console::end_cycle`), `Fx 1L..4R` reads the FX-return externals; both are one block late, like the FX
  return strips. The graph stays acyclic.
- **Output router** outputs (`topology::OUT_*`): card out 1-32, local XLR out 1-16, aux out 1-6, P16 1-16, AES50-A
  1-48, AES50-B 1-48, AES/EBU L/R, USB recorder L/R (170). Each is `(router input, gain)`; gain is +1, -1
  (`invert`) or 0 (`+M` tap of a muted strip). Gain changes on an unchanged source ramp over one block.
- **+M taps** follow the strip's effective mute at the last refresh: `mix/on` OFF, a member of an active mute group
  (`/config/mute`), or a member of a muted DCA (`/dca/N` `on` = OFF) [I: mute group / DCA effect on `+M`]. The
  engine's own fader-section mute (`strip::param::MUTE`) only affects `POST`. X036: the effective mute is one
  computation, `mix::MuteState::muted`, used by this table and by the mix composer (strip `POST`, assigns, sends).

## Resolution rules

| Model | Meaning in the table |
|---|---|
| `/config/routing REC\|PLAY` | selects the `IN` or `PLAY` block set for inputs 1-32 and the aux block |
| `IN`/`PLAY` fields `1-8..25-32` | `AN1-8.., A1-8..A41-48, B1-8.., CARD1-8.., UIN1-8..` -> routed `In 01-32` |
| `IN`/`PLAY` field `AUX` | `AUX1-4` = aux jacks 1-6; `AN1-2/4/6, A.., B.., CARD.., UIN..` replace aux 1..n, rest stay jacks [I] |
| `/config/userrout/in` 1-32 | 0 OFF, 1-32 local, 33-80 AES50-A, 81-128 AES50-B, 129-160 card, 161-166 aux jacks, 167/168 TB int/ext [I] |
| `/config/userrout/out` 1-48 | user-in values 0-168, then 169-184 Out 1-16, 185-200 P16 1-16, 201-206 aux out, 207/208 monitor L/R, 209 ? (silence) [I] |
| `/ch\|auxin/NN/config` source | OFF, In01-32, Aux 1-6 (routed), USB L/R, Fx 1L..4R (1 block late), Bus 01-16 (POST, 1 block late) |
| `/config/routing/CARD`, `AES50A`, `AES50B` | 8-blocks: input blocks, `OUT1-8/9-16`, `P161-8/9-16`, `AUX/CR` (aux out 1-6, monitor L/R), `AUX/TB` (aux jacks 1-6, TB int/ext [I]), `UOUT1-8..41-48`, `UIN1-8..25-32` |
| `/config/routing/OUT` (local XLR) | 4 fields of 4 outputs; each value names an 8-block, field 1-4/9-12 takes its first half, 5-8/13-16 its second half |
| `/outputs/main\|aux\|p16\|aes\|rec/NN` | `src` (OFF, Main L/R, M/C, bus, matrix, direct out ch/aux/FX, monitor, talkback) x `pos` (`IN/LC`..`POST`, `+M`) x `invert`; aux/P16/AES/rec outputs are fixed to their slot |

Monitor L/R (sources 74/75, `AUX/CR` channels 7/8, user-out 207/208) are the monitor node's L/R (X038), read by the
output router one block late (monitor-feedback externals; the host bridge `cr` / `phones` taps read the node
directly, without that block).
Talkback (source 76) is the microphone selected by `/config/talk` source. Output delay (`/outputs/main/NN/delay`,
X036) is a delay line per local XLR out inside the `OutputRouter` (bound by `console_map`, not part of the table).

## Reference: `fixtures/Rivers.scn` (tests/routing.rs)

Relevant lines: `/config/routing REC`, `IN B1-8 B9-16 B17-24 UIN25-32 AUX1-4`, `PLAY CARD1-8 CARD9-16 CARD17-24
CARD25-32 AUX1-4`, `/config/userrout/in 81..112`, `CARD UIN1-8 UIN9-16 UIN17-24 UIN25-32`, `OUT AUX/CR OUT13-16
OUT9-12 OUT13-16`, `/ch/24/config "MD" 1 WH 28`.

Input strips (`rivers_channel_sources_table`):

| Strip | Source value | REC (as saved) | PLAY |
|---|---|---|---|
| ch 1-23, 25-32 | In NN | AES50-B NN (ch 25-32 via UIN25-32 = userrout/in 105..112) | card in NN |
| ch 24 "MD" | In 28 | AES50-B 28 | card in 28 |
| aux 1-6 | Aux 1-6 | aux jacks 1-6 | aux jacks 1-6 |
| aux 7/8 "USB L/R" | USB L/R | USB player L/R | USB player L/R |

So with Rivers loaded as saved (REC), the DAW's card tracks do **not** reach the channels (they hear the AES50-B
stage box, silence in the simulator); switching `/config/routing PLAY` plays card 1-32 into the channels, exactly as
on the console. The card *outputs* carry the stage-box inputs (recording rig):

| Output | Rivers resolves to |
|---|---|
| card out 1-32 | AES50-B in 1-32 (UIN1-32 -> userrout/in) |
| local XLR 1-4 | aux out 1-4 = mtx 5, mtx 6, bus 13, bus 14 POST (`AUX/CR`) |
| local XLR 5-8, 13-16 | Out 13-16 = mtx 3, mtx 4, mtx 1, mtx 2 POST |
| local XLR 9-12 | Out 9-12 = bus 9-12 POST |
| aux out 1-6 | mtx 5, mtx 6, bus 13, bus 14 POST, off, off |
| AES50-A 1-48 | Out 9-16, Out 1-8, Out 1-8, Out 9-16, P16 1-8, P16 9-16 |
| AES50-B 1-48 | Out 1-8, Out 9-16, Out 9-16, Out 9-16, P16 1-8, P16 9-16 |
| P16 1-16 | ch 25 26 27 28 1 2 7 8 9 17 11 10 15 24 23 29 `PRE+M`; only ch 23 (Click) and 24 (MD) audible: the others are switched off or in a muted DCA (DCAs 1-5, 7, 8 are `OFF` in the scene) |
| AES/EBU L/R | main L/R POST |
| USB rec L/R | main L/R `<-EQ` |

## Daemon wiring and virtual soundcheck (X025)

`apps/x32-sim/src/console_host.rs`: the daemon has **one** `ParamStore` (`x32_model::power_on()`, then `--scene`
with X011's `load_scene`, full scope), shared by the OSC server and every audio session's console
(`Console::attach_store`; a console rebuilt for a new sample rate takes the store's RT consumer over with
`Console::detach_store` / `attach_store_consumer`). A store hook (`ChangeWatch::hook_then`, predicate
`RoutingControl::affects_table()`) bumps a generation and unparks the `x32-routing` thread, which calls
`RoutingControl::refresh` and publishes; the routers adopt the table at the next block start. Measured (debug build,
`console_host::tests::osc_routing_switch_changes_audio_within_a_block`): UDP `/config/routing` from a client -> table
published in ~0.5 ms, i.e. within one 1.33 ms block; the next cycle runs the new path. Zero allocations in
`Console::cycle` with store + routing refresh + soundcheck toggles (`crates/x32-engine/tests/alloc_soundcheck.rs`).

**Virtual soundcheck** (`crates/x32-engine/src/routing/soundcheck.rs`; daemon default on, `--no-virtual-soundcheck`,
control command `soundcheck [on|off]`, `status.json` `virtual_soundcheck` + `routing`):

1. *Record map*: card out *N* (via `/config/routing/CARD`, `UIN` -> `/config/userrout/in`, `UOUT` ->
   `/config/userrout/out`) carried raw input *P* (local, AES50-A/B, aux jack, talkback; not a mix output, not card in)
   => track *N* is *P*. The first card out wins if *P* was recorded twice.
2. While `/config/routing` is `REC`: every input strip (ch 1-32, aux 1-8) whose live source (REC blocks, user-in,
   strip source) resolves to a recorded *P* reads card in *N*. Unrecorded sources (aux jacks, USB) stay live.
3. While `/config/routing` is `PLAY`: the scene's PLAY blocks, unchanged (the user's explicit choice; toggling from
   X32-Edit stays audible when PLAY differs from the record map).
4. Outputs are never remapped (card outs keep carrying the live inputs, so the DAW never records its own playback),
   and the store is never written: `/config/routing` reads and saves as the scene had it.

Rivers.scn: card out *N* = AES50-B *N*, so with soundcheck ch 1-23, 25-32 <- card in *N* and ch 24 "MD" (In 28) <-
card in 28 (= the PLAY table); `status.json` reports `card_strips` 32, `soundcheck_strips` 32. Host outputs can now tap
`p16/n`, `aes50a/n`, `aes50b/n` too (x32-hostio `resolve`).

## Measurements

`tests/alloc_routing.rs`: 3000 console cycles (4 workers) with a table published every third cycle (>500 swaps):
0 allocations and 0 frees inside `Console::cycle`. The routers add one level (6 instead of 5) and copy 40 + 170
channels per block.
