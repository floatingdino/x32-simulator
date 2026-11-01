### 20-minute run: **PASS**

* daemon: x32-sim 0.1.0 (`/Users/sam/code/x32-simulator/.claude/worktrees/x067/target/soak/2026-11-02-20min-bridge/bin/x32-sim`), pid 57313, RT policy on, block 64, workers default (adaptive)
* driver: simulated HAL on `/x32soak.57253`, 512-frame IO buffer at 48 kHz, RT thread; IO restart every 4 min alternating 512 / 64 frames
* host bridge: `cr` and card out 31/32 on two simulated devices (256 frames, clock +40 ppm; `--hostio-sim`, nothing plays)
* program: multitrack /Users/sam/code/x32-simulator/fixtures/2025-10-13 (GRACE:ELLY)/P&W 2025-10-13 GRACE+ELLY.RPP (31 sources, 5520 s, looped from 0 s)
* scenes: A `/Users/sam/code/x32-simulator/.claude/worktrees/x067/target/soak/2026-11-02-20min-bridge/worst.scn` / B `/Users/sam/code/x32-simulator/.claude/worktrees/x067/fixtures/rivers-reaper.scn`, alternating every 5 min (`scene-load`)
* clients: 2 X32-Edit (OSC, 25 sets/s each, /xremote, /meters/0), FX type switch every 10 s, query probe 1/s; A/B toggle every 45 s; recording 120 s every 10 min; loudness poll every 5 s
* duration: 20 min after 120 s warm-up, samples every 10 s

| check | result | detail |
|---|---|---|
| duration | pass | 20.0 min measured after the warm-up (121 samples) |
| daemon | pass | alive for the whole run; `quit` answered; exit status: 0 |
| xruns (engine) | pass | 0 attributable to the engine, 0 after a late harness HAL wake-up (0 driver underruns, 0 daemon overruns); 0 HAL cycles in driver loopback (daemon heartbeat lost); limit 0 |
| cycle time | pass | 898509 cycles of 1333 µs: p50 74 / p99 98 (7.4 %) / p99.9 106 / max 213 µs (16.0 %); worst 10 s p99 106 µs; 0 cycles at or over the period (bucket resolution ~12 %); p99 limit 50 % |
| memory | pass | RSS 60.5 MB (median of the first 5 min) -> 58.2 MB (last 5 min): -3.92 % (limit < 5 %), trend -19.22 MB/h; max 65.8 MB; footprint 50.3 -> 45.6 MB |
| file descriptors | pass | floor 6 -> 6 (minimum over the first / last window), max 11 |
| threads | pass | floor 23 -> 23, max 26 |
| latency / drift | pass | daemon output margin over the HAL read 128 -> 128 frames (median of the 10 s minima, first / last window), range 128..128 (limit ±512) |
| host bridge | pass | 2 bridges on simulated devices: 0 of 116 settled samples not all Running; 0 underruns, 0 clock skews, 0 resyncs; drift estimate -40.1 ppm (expected -40.0 ±20), largest correction 50.3 ppm; latency 16.9..17.1 ms (spread limit 5 ms); 5 driver IO restarts |
| OSC latency | pass | 1203 probes: p50 0.12 / p99 0.33 / max 1.23 ms, 0 lost (0.00 %); limits p99 50 ms, lost 0.1 % |
| meter freshness | pass | 24246 /meters/0 packets, longest gap 119 ms (limit 1000 ms), 100 % of packets changed |
| load applied | pass | 60500 OSC sets (94970 change notifications to client B), 4 scene loads, 27 A/B toggles, 121 FX type switches, 2 recordings, 242 loudness polls; 0 control errors; recorder dropped 0 frames, loudness analyser lapped 0 times |
| harness | info | HAL thread latest wake-up 697 µs after its deadline; 0 HAL cycles without program audio ready |
