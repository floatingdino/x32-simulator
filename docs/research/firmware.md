# Firmware container analysis (X005)

Subject: `fixtures/dcp_corefs_release-4.15-20260729.zip` containing one file,
`dcp_corefs_release-4.15-20260729.update` (7,851,008 bytes = 15,334 x 512; not committed to git).
Method: `xxd`, `strings`, pure-Python parsing and entropy scans (`python3 -I`). Static only; nothing executed. In
line with the WING precedent (wing-simulator docs/research/firmware.md), no key recovery, brute force or decryption
was attempted.

## Bottom line

- **It is genuine X32-family firmware**, version `4.15-0-g01d3ed4f` (git-describe tag). It is a single image for the
  whole X32/M32 family: per-model logos and init files exist for X32, X32 Compact (X32C), X32 Producer (X32P),
  X32 Rack, X32 Core, M32, M32C, M32R (Midas) and a `TZ` variant (unidentified OEM/rebrand).
- **The container is a simple, fully parsed file table; every payload inside it is encrypted.** Names, sizes and
  offsets are clear text; contents are not (≈8.0 bits/byte, length-preserving, no keystream reuse across files).
  `tools/firmware-extract/dcp_update.py` lists and splits it; the split files are still ciphertext.
- **Nothing is directly usable for DSP fidelity** (no EQ/dyn curves, FX tables or meter scaling in clear). What is
  usable is metadata: the factory library names (channel, FX, monitor, routing presets), the processor/board
  inventory, and confirmation of which assets exist (default init scene per model, 4/6-band EQ init presets).
  Fidelity stays clean-room: manuals, OSC semantics, `.scn` files and measurement (docs/ARCHITECTURE.md).

## Container format (`.update`)

Little-endian, 128-byte records, then payloads on 512-byte (sector) boundaries.

| Record | Bytes 0..87 | 88..91 (u32) | 92..95 (u32) | 96..127 |
|---|---|---|---|---|
| 0 (header) | version string `4.15-0-g01d3ed4f`, NUL padded | entry count (197) | total size in 512-byte sectors (15,334 = file size) | 32-byte opaque field |
| 1..count | file path, NUL padded (e.g. `binary/dcpapp.bin`) | start sector (offset = n x 512) | payload length in bytes | 32-byte opaque field |

- Table is 198 x 128 = 25,344 bytes; first payload at sector 50 (0x6400). Payloads are contiguous in table order;
  slack to the next 512-byte boundary is random filler (not zeros/0xFF).
- The 32-byte per-file field is not SHA-256 of the stored bytes (0/197 match) and not of the header. It is
  deterministic in content: files that are presumably identical (same-size `prefs/*.init` groups: X32 = M32,
  X32CORE = M32C, X32C = X32P = X32RACK = M32R) share the full field, and all eight `.init` files share its first 16
  bytes. Looks like an encrypted digest or an encrypted header block; not investigated further (crypto).
- Payload properties: lengths are arbitrary (not padded to 16), so a stream/CTR-style mode; byte-wise agreement
  between same-size ciphertexts is at the 1/256 chance rate even for presumably identical plaintexts (e.g.
  `logo/X32.bmp` vs `logo/X32C.bmp`), so a per-file nonce/IV. No zlib/lzma/gzip/xz/squashfs/ELF signatures decode.
  The only clear text in the whole file is the record table.

## File list (197 entries)

Generate with `python3 -I tools/firmware-extract/dcp_update.py <file.update>`; summary:

| Group | Files | Notes (inferred from names/sizes, unverified) |
|---|---|---|
| `binary/dcpapp.bin` | 1 x 1.49 MB | Main surface/"DCP" application (UI, OSC/network, scene/library handling). Largest binary. |
| `binary/mixdsp_image_48k_2`, `binary/fxdsp_image_48k_2` | 50,776 B, 32,256 B | Mixing DSP and FX DSP images (the X32 uses Analog Devices SHARC DSPs; `48k` = 48 kHz build). This is where EQ/dyn/FX coefficients would live. Encrypted. |
| `binary/fpga_image_48k_lattice`, `..._xilinx` | 583 KB, 515 KB | FPGA bitstreams for two board revisions (Lattice vs Xilinx part). |
| `binary/fader_{l,m,r}_{A,M,O,R,T}.bin`, `faderC_*`, `faderP_*` | ~4.6-37 KB each (19) | Fader-bank MCU firmware per section (left/mid/right) and per model variant. |
| `binary/chedit*_*.bin`, `core_A`, `m32c_A`, `mcu_ui_A`, `rack_A`, `userctrl_A` | 4-34 KB | Channel-strip, user-controls, UI and model-specific sub-MCUs. Suffix letters look like model codes (C = Compact, P = Producer, R = Rack, M = M32 ...; A/O/T unidentified). |
| `libs/libchan.idx` + 76 `libs/libchan/*.chn` | ~450-463 B each | Factory channel presets: BBM (15), Camp (18), Moshay (8), TJ (20), Whisky (15) sets, e.g. `TJ Kick D6`, `Whisky Snare Top`, `Moshay Vocal`. |
| `libs/libfx.idx` + 54 `libs/libfx/*` | ~190-222 B each | Factory FX presets. `.fx` = single effect, name prefixed by the X32 effect type code (`HAL Big Concert`, `PLT Vocal Plate`, `VRV Drum Treat`, `DEL Memory Man`, `ROT B3 Leslie`, `LIM Squeezer`, `ENH Final Mix`, `WDS Stereorizer`, `DLF`, `DL3`, `DCH`, `CCH`, `FCH`, `DPT`, `MOO`, `TRP`, `SGA`, `STE`, `STI`, `STS`, `SEH`, `RVR`, `VRR`, `AMB`, `GTR`, `PHA`, `FLA`, `CHO`). `.efx` = artist presets (BBM, TJ). |
| `libs/libmon.idx` + 6 `.mon` | ~325 B | Personal-monitor (P16/Ultranet) presets: `12 Mono`, `12 Stereo`, `Ultranet 12`, `Ultranet 16`, `Empty`, `Credits`. |
| `libs/librout.idx` + 4 `.rou` | ~380 B | Routing presets: `local`, `aes50a`, `aes50b`, `cardpb`. |
| `logo/*.bmp` | 70-205 KB | Boot logos per model (X32, X32C, X32P, X32RACK, M32, M32R, TZ, splash). |
| `prefs/<MODEL>.init` | ~46 KB each (8) | Per-model initial console state (most likely the default/"init" scene; 3 distinct contents across 8 models). |
| `prefs/eq4band.init`, `prefs/eq6band.init` | 101 B, 136 B | Default EQ settings for 4-band (channel) and 6-band (bus/main) EQs. |
| `prefs/sysprefs` | 2,026 B | Default system preferences. |
| `styles/ablesque.rsrc.z` | 2.85 MB | UI resources (`.z` suggests zlib inside the encryption). |

Observation: library files are small (FX presets ~200 B, channel presets ~455 B). The published X32 library format
is text (OSC-like lines); text of that kind for a full channel preset would usually be larger, so these may be a
compact/binary or compressed form. Unknown without plaintext.

## What is usable for fidelity

- **Directly:** nothing numeric. No EQ/dyn curve tables, FX parameter tables, meter scaling or OSC path strings are
  visible (only the file table is clear).
- **Indirectly:**
  - The factory library inventory (names above) can seed the simulator's library catalogue (X015),
    with contents taken from a real console export or X32-Edit, not from this file.
  - The FX preset name prefixes confirm X32 effect-type mnemonics used in library naming.
  - Confirms the firmware ships a default init state per model and default 4-band/6-band EQ presets: the
    simulator should model "init scene" and "EQ reset" defaults per model; the values should come from a real
    console (initialise, then save a `.scn`) or the public OSC documentation.
  - Hardware inventory: separate mix-DSP and FX-DSP images, an FPGA, and many surface MCUs. Matches the public
    picture of the X32 (DSP-based mixing, FX on a dedicated DSP), useful for the architecture doc only.
- Cross-check: X32-Edit 4.4.1 (`fixtures/extracted/X32-Edit.app`) does not embed the factory libraries; it only
  references `~/.X32-Edit/Xlib/libchan` for user libraries.

## Not done / remaining (timebox)

- No decryption or key search (out of scope by project policy; same stance as the WING analysis).
- Clean ways to get the plaintext assets (preferred, for a human with hardware):
  1. On a real X32/M32: Utility/Library, export factory channel/FX/routing presets to USB; Setup, initialise the
     console and save a scene (`.scn`) per model to capture the init state; reset EQ to get 4/6-band defaults.
  2. Public documentation (Behringer X32 OSC protocol document, community "Unofficial X32/M32 OSC" reference) for
     FX parameter ranges and meter scaling.
- Older X32 firmware releases (2.x/3.x) may have used a different, possibly unencrypted container; not checked (no
  other image available). Low priority.

## Reproduce

```
python3 -I tools/firmware-extract/dcp_update.py fixtures/extracted/firmware/dcp_corefs_release-4.15-20260729.update --verify
python3 -I tools/firmware-extract/dcp_update.py <file.update> --extract fixtures/extracted/firmware/dcp_corefs_4.15
```

Output goes under `fixtures/extracted/` (gitignored). Never commit the extracted files.
