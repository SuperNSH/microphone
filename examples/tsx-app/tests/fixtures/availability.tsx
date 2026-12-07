import { mount, signal, Text, View } from "nsh";
import {
  type AvailabilityState,
  type MicrophoneAvailability,
  Recorder,
  memoryBackend,
  recorderError,
  useMicrophoneAvailability,
  type RecorderBackend,
} from "nsh-microphone";

const reads = signal(0);
let readCount = 0;
let failNextCheck = false;
const memory = memoryBackend();
const backend: RecorderBackend = {
  ...memory,
  checkPermissions: async () => {
    if (failNextCheck) {
      failNextCheck = false;
      throw recorderError("ERR_MICROPHONE_NOT_AVAILABLE");
    }
    readCount += 1;
    reads.set(readCount);
    return memory.checkPermissions();
  },
};
const recorder = new Recorder({ backend });
let handle: MicrophoneAvailability | null = null;

function describe(state: AvailabilityState): string {
  if (state.status === "checking") return "availability checking";
  if (state.status === "failed") return `availability failed ${state.error.code}`;
  return `availability ${state.availability.permission} device ${state.availability.hasInputDevice}`;
}

function Reader() {
  const availability = useMicrophoneAvailability({ recorder });
  handle = availability;
  let runs = 0;
  const line = () => {
    runs += 1;
    return `${describe(availability.state())} runs ${runs}`;
  };
  return <Text testID="availability" class="text-foreground">{line()}</Text>;
}

function App() {
  return (
    <View class="flex-1 gap-3 p-4">
      <Reader />
      <Text testID="reads" class="text-foreground">{`reads ${reads()}`}</Text>
      <Text
        testID="fail"
        role="button"
        onPress={() => {
          failNextCheck = true;
        }}
        class="rounded-(--radius) bg-muted px-3 py-2"
      >
        Fail
      </Text>
      <Text
        testID="refresh"
        role="button"
        onPress={() => handle?.refresh()}
        class="rounded-(--radius) bg-muted px-3 py-2"
      >
        Refresh
      </Text>
    </View>
  );
}

mount(App);
