---
title: Voice Note Screen
summary: Record a WAV file, show the level, then stop or cancel.
---

## Complete screen

```tsx
import { mount, signal, Text, View } from "nsh";
import { asRecorderError, Recorder } from "nsh-microphone";

const recorder = new Recorder();
const status = signal("idle");
const level = signal(0);
let stopMeter: (() => void) | null = null;

function endMeter() {
  stopMeter?.();
  stopMeter = null;
  level.set(0);
}

async function record() {
  try {
    await recorder.start({ encoder: "wav", output: { kind: "file", path: "note.wav" } });
    status.set("recording");
    stopMeter = recorder.onAmplitudeChanged(100, (amplitude) => level.set(amplitude.peak));
  } catch (error: unknown) {
    status.set(asRecorderError(error).code);
  }
}

async function stop() {
  try {
    const { path } = await recorder.stop();
    endMeter();
    status.set(`saved ${path ?? "without a file"}`);
  } catch (error: unknown) {
    status.set(asRecorderError(error).code);
  }
}

async function cancel() {
  try {
    await recorder.cancel();
    endMeter();
    status.set("cancelled");
  } catch (error: unknown) {
    status.set(asRecorderError(error).code);
  }
}

function App() {
  return (
    <View class="flex-1 gap-3 p-4">
      <Text class="text-foreground">{status()}</Text>
      <Text class="text-foreground">{`peak ${level().toFixed(2)}`}</Text>
      <Text role="button" onPress={record}>Record</Text>
      <Text role="button" onPress={stop}>Stop</Text>
      <Text role="button" onPress={cancel}>Cancel</Text>
    </View>
  );
}

mount(App);
```

The demo uses the relative path `note.wav`. In your app, pass an absolute writable path. On the web the path is ignored and `stop` returns a `blob:` URL. The [demo app](https://github.com/SuperNSH/microphone/blob/master/examples/demo/App.tsx) and the [Rust app](https://github.com/SuperNSH/microphone/blob/master/examples/rust-app/src/lib.rs) are complete projects.
