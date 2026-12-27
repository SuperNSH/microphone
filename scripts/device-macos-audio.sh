#!/usr/bin/env bash
set -euo pipefail
brew install blackhole-2ch blackhole-16ch switchaudio-osx
sudo killall coreaudiod || true
for _ in $(seq 1 30); do
  SwitchAudioSource -a -t input | grep -q "BlackHole 2ch" && break
  sleep 2
done
SwitchAudioSource -t input -s "BlackHole 2ch"
SwitchAudioSource -t output -s "BlackHole 2ch"
python3 - <<'TONE' "$RUNNER_TEMP/tone.wav"
import math, struct, sys, wave
with wave.open(sys.argv[1], "wb") as out:
    out.setnchannels(2)
    out.setsampwidth(2)
    out.setframerate(48000)
    frames = (int(12000 * math.sin(2 * math.pi * 440 * n / 48000)) for n in range(48000 * 30))
    out.writeframes(b"".join(struct.pack("<hh", v, v) for v in frames))
TONE
nohup sh -c "while true; do afplay '$RUNNER_TEMP/tone.wav' || sleep 1; done" > /dev/null 2>&1 &
