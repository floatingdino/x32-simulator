# Recording outputs from the daemon (X051)

`x32-sim` can record any console outputs to WAV while you play the multitrack through it: the
main LR mix, stems from buses or matrices, channels at any tap point, the card / local / P16
outputs, the control room. Recording never touches the audio thread's timing: the engine copies
each block into a preallocated ring and a separate writer thread writes the files.

For offline bounces faster than real time, use `x32-render` ([x32-render.md](x32-render.md));
the tap names below are the same.

## From the command line (control socket)

```sh
x32-sim --ctl "record start mainlr bus/01-02 bus/03-04"        # 24-bit, new folder
x32-sim --ctl "record status"
x32-sim --ctl "record pause"     # paused time is skipped, not recorded as silence
x32-sim --ctl "record resume"
x32-sim --ctl "record stop"      # finalizes the files, prints a summary
```

`record start <tap>... [s24|f32] [path]`

* **Taps** (one file per tap, a range is one multi-channel file):

  | Tap | Channels | Signal |
  |---|---|---|
  | `mainlr` | 2 | main LR post-fader |
  | `mc` | 1 | mono / centre |
  | `bus/01-02`, `bus/5` | 1 per bus | mix buses (a pair is a stereo stem) |
  | `mtx/1-2` | 1 per matrix | matrices |
  | `ch/1-32`, `auxin/1-8`, `fxrtn/1-8` | 1 per strip | input strips |
  | `cr`, `phones` | 2 | control room / phones (monitor section, solo) |
  | `rec` | 2 | the USB recorder patch (`/outputs/rec`) |
  | `aes` | 2 | AES/EBU out |
  | `card/1-32`, `local/1-16`, `aux/1-6`, `p16/1-16`, `aes50a/..`, `aes50b/..` | as listed | physical outputs after the output patch |

  Strip taps take a tap point: `@in`, `@preeq`, `@posteq`, `@pre`, `@post` (default), e.g.
  `bus/01-02@pre`, `ch/1-8@in`.
* **Format**: `s24` (24-bit PCM, default, rounded, no dither) or `f32` (32-bit float, the
  engine's samples bit for bit). Files over 4 GiB become RF64 automatically.
* **Path** (optional, to the end of the line, must start with `/`, `~` or `.`): a folder for the
  files, or a `.wav` file when recording a single tap. Without it the files go to
  `<state-dir>/recordings/<UTC yyyymmdd-hhmmss>/` (`mainlr.wav`, `bus-01-02.wav`, ...). The state
  dir is `~/Library/Application Support/X32Simulator` unless `--state-dir` says otherwise.

All files of one recording start and end on the same sample. A file's header is updated every
2 s, so it can be opened while it grows.

`status.json` has a `record` block (state, taps, files, seconds, `dropped_frames`, `overruns`,
the last recording's summary and the USB recorder state).

### Dropped audio

If the disk cannot keep up for more than 4 s, whole engine blocks are dropped instead of
stalling the audio: `record status`, the stop summary and `status.json` show the dropped frames.
The recording stays block-aligned but has gaps; record fewer channels or to a faster disk.

### Limits

* An audio session must be running (driver attached, or `--dummy-clock`).
* If the audio session restarts at another sample rate during a recording, the status shows an
  error: stop and start again.

## From the menu-bar app

While x32-sim runs, the **Record** section shows the recorder: tick taps in the **Taps** menu
(main LR, M/C, bus and matrix pairs, control room, the USB recorder patch, all card outs), add
any other tap in the text field, choose 24-bit or 32-bit float and press **Record**; **Pause** /
**Stop** while it runs. **Recordings** opens the folder.

## From X32-Edit: the USB recorder

X32-Edit's Recorder panel works like a USB stick in the console:

* **Record** starts recording the console's recorder source, the `/outputs/rec` L/R patch (set it
  in Routing > Outputs > USB recorder, or `/outputs/rec/01..02`), to
  `<state-dir>/recordings/usb/R_<UTC yyyymmdd-hhmmss>.wav` (24-bit stereo at the engine rate), after the recorder trim (`/config/tape` gain L/R).
* **Pause** pauses, **Record** resumes, **Stop** finalizes the file.
* The elapsed time runs in the panel (`/-stat/tape/etime`), the file name shows as the title.
* Playback, fast-forward and rewind are not emulated: the panel returns to stop.
* The X-Live card recorder controls (`/-stat/urec/state`) drive the same recorder.

The USB recorder and a control-socket recording can run at the same time.
