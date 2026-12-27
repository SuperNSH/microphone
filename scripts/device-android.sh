#!/usr/bin/env bash
set -uo pipefail
cd "$(dirname "$0")/.."
python3 -u scripts/android-permission-taps.py &
taps=$!
status=0
cd examples/device-app
nsh test --target android permission/permission.test.tsx || status=1
kill "$taps" 2>/dev/null
adb shell pm grant com.longbridge.nsh.host android.permission.RECORD_AUDIO || true
nsh test --target android tests/device.test.tsx || status=1
adb logcat -d -t 2000 | grep -iE "microphone|AndroidRuntime|DEBUG|FATAL|nsh" | tail -200
exit "$status"
