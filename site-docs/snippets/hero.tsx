import { signal, Text, View } from "nsh";
import { asRecorderError, Recorder } from "nsh-microphone";

const recorder = new Recorder();

export function VoiceNote(props: { path: string }) {
  const status = signal("idle");

  async function record() {
    try {
      await recorder.start({ encoder: "wav", output: { kind: "file", path: props.path } });
      status.set("recording");
    } catch (error: unknown) {
      status.set(asRecorderError(error).code);
    }
  }

  async function stop() {
    try {
      const { durationMs } = await recorder.stop();
      status.set(`saved ${durationMs ?? 0} ms`);
    } catch (error: unknown) {
      status.set(asRecorderError(error).code);
    }
  }

  return (
    <View class="gap-3 p-4">
      <Text class="text-foreground">{status()}</Text>
      <Text role="button" onPress={record}>Record</Text>
      <Text role="button" onPress={stop}>Stop</Text>
    </View>
  );
}
