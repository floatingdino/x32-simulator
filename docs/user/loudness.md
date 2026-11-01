# Loudness meter and reference track: mastering-style feedback while you mix

The simulator measures the loudness of your mix as it plays, the way a mastering engineer's meter would, and can swap
a commercial reference track into your control-room / headphone feed so you can compare your mix against it at the
same loudness.

## What is measured

By default the meter reads the **Main LR, post fader**, which is what leaves the console:

| Reading | Meaning |
|---|---|
| **I** (integrated) | Loudness of everything played since the last reset, gated per EBU R128 / ITU-R BS.1770-4 (LUFS). This is the number streaming services normalise to. |
| **S** (short-term) | Loudness of the last 3 seconds (LUFS). Watch this while you work on a section. |
| **M** (momentary) | Loudness of the last 400 ms (LUFS). |
| **LRA** | Loudness range (EBU Tech 3342, LU): how much the song moves between its quiet and loud parts. |
| **TP** (true peak) | Highest inter-sample peak (dBTP, 4x oversampled), since the reset and over the last second. The menu shows the max in orange above -1 dBTP, the usual streaming ceiling. |
| **PLR** | Peak-to-loudness ratio: true-peak max minus integrated (LU). Low PLR means a heavily limited, dense master. |
| **Corr** | Phase correlation of L and R (+1 mono-compatible, 0 wide, below 0 out of phase: check mono fold-down). |

The meter is accurate to the EBU test signals (Tech 3341: ±0.1 LU; true peak within -0.4..+0.2 dB).

**Reset** whenever you start the song again, so that the integrated value and the true-peak max cover one pass.
Changing the source also resets.

### Other sources

You can meter any post-fader bus or matrix instead of Main LR:

- `main` (Main LR), `mc` (Mono / Centre), `mon` (the monitor bus: solo or the monitor source, after level / dim)
- `bus 3` (one bus, measured as a mono programme) or `bus 1-2` (a stereo-linked pair, measured as L / R)
- `mtx 2` or `mtx 1-2`

Mono sources are measured as one channel, as BS.1770 defines for mono programmes (a 0 dBFS sine reads -3.0 LUFS), and
show no correlation.

## Reference track A/B

Load a finished master (WAV: 16/24/32-bit PCM or float, any sample rate, mono or stereo) and switch it on: the
**control-room and phones outputs** play the reference instead of your monitor. Your mix outputs (card outs to the DAW,
P16, AES50, local / aux outs, the console's Monitor L/R output-patch sources) and all meters keep the mix, so a
recording or a show running on the other outputs is never affected.

- **Loudness match** (on by default): the reference is turned down or up by the difference between your mix's
  integrated loudness and the reference's, so you compare tone and balance, not volume. The gain follows your mix as
  its integrated value settles. **Trim** adds a fixed offset.
- The reference follows the **monitor level knob and DIM**, like the mix does.
- It plays as a **free-running loop**: the position keeps moving while the reference is off, like a second deck playing
  along, so switching back and forth lands wherever the track "is". **Restart** plays it from the top.
- Switching is a short crossfade (one engine block), so it does not click.

## Menu bar app

While x32-sim runs, the menu shows a **Loudness** row: the source (click it to choose another), **Reset**, and the
readout **I / S / TP / Corr** (hover for LRA and PLR). Below it, the **Reference** switch, the loaded track with its
loudness and the matching gain, and a **…** menu with **Load Reference…**, **Loudness Match** and **Unload**.

## Control socket / command line

```
x32-sim --ctl "loudness"                    # readings as JSON (also status.json "loudness")
x32-sim --ctl "loudness reset"
x32-sim --ctl "loudness source bus 1-2"     # or: main, mc, mon, bus N, mtx N, mtx N-N+1
x32-sim --ctl "reference load /Users/me/Music/reference-master.wav"
x32-sim --ctl "reference on"                # or: off, toggle
x32-sim --ctl "reference match off"         # or: on
x32-sim --ctl "reference trim -2"           # dB, -40 .. +20
x32-sim --ctl "reference restart"
x32-sim --ctl "reference unload"
x32-sim --ctl "reference"                   # reference state as JSON
```

Paths must be absolute. Loading decodes the file in the background (the reply comes at once with its length and
format; `status.json` shows `"state": "loading"` and then `"ready"`). Tracks up to 30 minutes; files with more than two
channels play their first two.

## Notes and limits

- The reference plays on the `cr` and `phones` host outputs: route one of them to your speakers or headphones in the
  host-output routing (the default route `cr -> "default" 1/2` does this).
- The monitor's mono switch, delay and talkback dim do not apply to the reference.
- If the meter cannot keep up (a very busy machine), `lapped` in the status counts the gaps.
