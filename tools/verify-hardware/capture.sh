#!/bin/sh
# Play the kit's stimulus into the X32 (card in 1 over X-USB) and record card outs 1/2 to
# <recordings>/<scene>.wav. Alternative to the REAPER session (session.RPP).
#
#   capture.sh <kit-dir> <scene> [recordings-dir]
#
# Needs sox (brew install sox) and the X32's X-USB card as a CoreAudio device (default name
# "X-USB"; override with X32_DEVICE="name as shown in Audio MIDI Setup"). The stimulus goes to the
# console only, never to the Mac's speakers. Any other recorder works too: play suite.wav into
# card in 1, record card outs 1+2 (stereo), 48 kHz, starting >= 1 s before playback and ending
# >= 12 s after it; save as <recordings>/<scene>.wav.
set -eu
KIT=${1:?kit dir}
SCENE=${2:?scene name (see run-sheet.md)}
REC=${3:-recordings}
DEV=${X32_DEVICE:-X-USB}
command -v sox >/dev/null 2>&1 || { echo "sox not found: brew install sox" >&2; exit 1; }
[ -f "$KIT/scenes/$SCENE.scn" ] || { echo "no such scene: $KIT/scenes/$SCENE.scn" >&2; exit 1; }
SECS=$(sed -n 's/.*"suite_seconds": *\([0-9]*\).*/\1/p' "$KIT/manifest.json")
PAD=$(sed -n 's/.*"capture_pad_seconds": *\([0-9]*\).*/\1/p' "$KIT/manifest.json")
DUR=$((SECS + ${PAD:-14}))
mkdir -p "$REC"
echo "recording $DUR s from $DEV -> $REC/$SCENE.wav (scene must already be recalled on the X32)"
sox -q -t coreaudio "$DEV" -r 48000 -b 24 -c 2 "$REC/$SCENE.wav" trim 0 "$DUR" &
RECPID=$!
sleep 1.5
# mono stimulus on card in 1 only (channel 2..n silent)
sox -q "$KIT/suite.wav" -t coreaudio "$DEV" remix 1 0 rate 48000
wait "$RECPID"
echo "done: $REC/$SCENE.wav"
