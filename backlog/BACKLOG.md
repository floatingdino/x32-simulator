# Backlog index

Source of truth is each task file's header. `python3 tools/backlog.py [--ready]`.

```
X001  S0 done        agent-X001   Repo scaffold: workspace + forked reusable crates
X002  S0 done        agent-X002   Research: X32 OSC protocol + X32-Edit session
X003  S0 done        agent-X003   Research: X32 parameter schema (every node)
X004  S0 done        agent-X004   Research: X32 signal flow + DSP model catalog
X005  S0 done        agent-X005   Research: X32 firmware container (timeboxed 2h)
X006  S0 done        agent-X006   Research: Wing Simulator reuse audit + DSP licensing
X007  S0 done        agent-X007   Research: X32-Edit emulation harness -> exact tapers + EQ/GEQ/dyn curves
X010  S1 done        agent-X010   x32-model: generated node tree + values/tapers
X011  S1 done        agent-X011   Scene .scn load/save round-trip (+ presets)
X012  S1 done        agent-X012   OSC server UDP 10023 (get/set/node/subscriptions)
X013  S1 done        agent-X013   Meter transport (synthetic)
X014  S1 done        agent-milestones Milestone v0.1: X32-Edit control loop
X015  S1 done        agent-X015   Shows, scenes, snippets, cues, libraries + persistence
X016  S1 done        agent-X016   Research: power-on defaults + .shw/.snp/.bnk headers via X32-Edit emulation
X020  S2 done        agent-X020   HAL driver: X32 Simulator 32x32
X021  S2 done        agent-X021   Engine RT host + parallel scheduler (X32 graph skeleton)
X022  S2 done        agent-X022   Host output bridge + routing config
X023  S2 done        agent-X023   X32 I/O routing (input blocks, user patch, output patch)
X024  S2 done        agent-milestones Milestone v0.2: audio passthrough
X025  S2 done        agent-X025   Virtual soundcheck mode + daemon routing refresh
X030  S3 done        agent-X030   x32-dsp primitives (fork + X32 additions)
X031  S3 done        agent-X031-X032 Preamp/trim, polarity, low cut, channel delay
X032  S3 done        agent-X031-X032 Gate block (EXP2/EXP3/EXP4/GATE/DUCK + key)
X033  S3 done        agent-X033   EQ blocks: channel 4-band, bus/main/mtx 6-band
X034  S3 done        agent-X034   Dynamics block (COMP/EXP, RMS/PEAK, LIN/LOG, key)
X035  S3 done        agent-X035   Channel strip assembly + processing order
X036  S3 done        agent-X036   Pan, fader, mute, sends, 16 busses, LR, M/C (LCR), matrices
X037  S3 done        agent-X037   Bus/main/matrix strip processing
X038  S3 done        agent-X038   DCA, mute groups, solo/monitor, talkback, oscillator
X039  S3 done        agent-X039   Real metering (all /meters banks + RTA)
X03A  S3 done        agent-X03A   Control->RT parameter pipeline
X03B  S3 done        agent-X03B   Automixer (X/Y groups)
X03C  S3 done        agent-X03C   Milestone v0.3: full standard mix
X040  S4 done        agent-X040   FX rack framework (8 slots, send/insert, stereo/dual)
X041  S4 done        -            FX milestone: all 61 FX types (umbrella)
X041a S4 done        agent-X041a  FX family: Graphic EQs
X041b S4 done        agent-X041b  FX family: Lexicon-480L-style reverb engine
X041c S4 done        agent-X041c  FX family: Vintage and shaped reverbs
X041d S4 done        agent-X041d  FX family: Delays
X041e S4 done        agent-X041e  FX family: Chorus, flanger, phaser, dimension
X041f S4 done        agent-X041f  FX family: Filter, rotary, tremolo, sub-octave, pitch
X041g S4 done        agent-X041g  FX family: Combination effects
X041h S4 done        agent-X041h  FX family: Dynamics effects
X041i S4 done        agent-X041i  FX family: Pultec family (Xtec EQ1/EQ5)
X041j S4 done        agent-X041j  FX family: Vintage compressors (Fair/Leisure/Ultimo)
X041k S4 done        agent-X041k  FX family: Enhancers and stereo tools
X041l S4 done        agent-X041l  FX family: Amp and tube
X050  S5 done        agent-X050   Offline renderer (x32-render)
X051  S5 done        agent-X051   Record/bounce outputs from the daemon
X052  S5 done        agent-X052   A/B scenes + save console-compatible .scn
X053  S5 done        agent-X053   Scene diff tool (x32-diff)
X054  S5 done        agent-X054   Menu-bar app (X32SimMenu)
X055  S5 done        agent-X055   DAW sync: scene/snippet recall via OSC/MIDI
X056  S5 done        agent-X056   Engineer tools: LUFS/true-peak, correlation, reference A/B
X057  S5 done        agent-X057   MIDI transmit + DAW remote modes (Mackie/HUI/CC)
X060  S6 done        agent-X060   Perf suite: full scene 32ch + 8 FX
X061  S6 done        agent-X061   Soak test 8h
X062  S6 done        agent-X062   Fidelity suite + report
X063  S6 done        agent-X063   Packaging, user docs, release CI
X064  S3 done        agent-X064   Harden load-sensitive timing tests
X065  S3 done        agent-X065   Bind remaining audio params (mono/link, solo masterctrl/mute, tape gains)
X066  S6 done        agent-X066   Host output bridge stuck in Priming / underruns on the live daemon
X067  S6 done        agent-X067   Follow-ups: flaky recorder test, soak warm-up/RSS trend, host bridge in soak
X068  S6 done        agent-X068   Daemon joins a running driver epoch at the read position; bridge drift-sign docs
X069  S6 done        agent-X069   Silence stale ring data at IO restart; DriverSim models the real driver's join/recover
```
