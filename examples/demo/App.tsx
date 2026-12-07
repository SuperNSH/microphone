import { mount, signal, Text, View } from "nsh";
import { asRecorderError, Recorder } from "nsh-microphone";

const recorder = new Recorder();
const status = signal("idle");
const level = signal("level 0.00");
let stopMeter: (() => void) | null = null;

function endMeter() {
  stopMeter?.();
  stopMeter = null;
}

function record() {
  status.set("starting");
  recorder
    .start({ encoder: "wav", output: { kind: "file", path: "note.wav" } })
    .then(
      () => {
        status.set("recording note.wav");
        stopMeter = recorder.onAmplitudeChanged(100, (amplitude) =>
          level.set(`average ${amplitude.average.toFixed(2)} peak ${amplitude.peak.toFixed(2)}`),
        );
      },
      (error: unknown) => status.set(asRecorderError(error).code),
    );
}

function stop() {
  recorder.stop().then(
    (recording) => {
      endMeter();
      level.set("level 0.00");
      status.set(`stopped ${recording.path ?? "without a file"}`);
    },
    (error: unknown) => status.set(asRecorderError(error).code),
  );
}

function cancel() {
  recorder.cancel().then(
    () => {
      endMeter();
      level.set("level 0.00");
      status.set("cancelled");
    },
    (error: unknown) => status.set(asRecorderError(error).code),
  );
}

function App() {
  return (
    <View class="flex-1 gap-3 p-4">
      <Text testID="title" class="text-foreground">nsh-microphone demo</Text>
      <Text testID="status" class="text-foreground">{status()}</Text>
      <Text testID="level" class="text-foreground">{level()}</Text>
      <Text testID="record" role="button" onPress={record} class="rounded-(--radius) bg-muted px-3 py-2">
        Record to note.wav
      </Text>
      <Text testID="stop" role="button" onPress={stop} class="rounded-(--radius) bg-muted px-3 py-2">
        Stop
      </Text>
      <Text testID="cancel" role="button" onPress={cancel} class="rounded-(--radius) bg-muted px-3 py-2">
        Cancel
      </Text>
    </View>
  );
}

mount(App);
