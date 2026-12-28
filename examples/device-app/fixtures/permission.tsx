import { mount, signal, Text, View } from "nsh";
import { asRecorderError, Recorder } from "nsh-microphone";

const answers = signal<string[]>([]);
const finished = signal(false);
const recorder = new Recorder();

async function step(name: string, body: () => Promise<string>) {
  let answer: string;
  try {
    answer = await body();
  } catch (error) {
    answer = asRecorderError(error).code;
  }
  console.log(`${name} ${answer}`);
  answers.set([...answers(), `${name} ${answer}`]);
}

async function run() {
  await step("check", () => recorder.checkPermissions());
  await step("first", () => recorder.requestPermissions());
  await step("after", () => recorder.checkPermissions());
  await new Promise<void>((resolve) => setTimeout(resolve, 3000));
  await step("second", () => recorder.requestPermissions());
  await step("then", () => recorder.checkPermissions());
  finished.set(true);
}

function App() {
  run();
  return (
    <View class="flex-1 gap-1 p-4">
      {answers().map((line) => (
        <Text class="text-foreground">{line}</Text>
      ))}
      {finished() ? (
        <Text testID="finished" class="text-foreground">
          finished
        </Text>
      ) : null}
    </View>
  );
}

mount(App);
