import { expect, test } from "nsh/test";
import { Recorder, memoryBackend, type RecorderError } from "nsh-microphone";

test("an interruption pauses the recording until it is resumed", async () => {
  const backend = memoryBackend();
  const recorder = new Recorder({ backend });
  const states: string[] = [];
  recorder.onStateChanged((state) => states.push(state));
  await recorder.start({});
  expect(backend.interrupt()).toBe(true);
  expect(recorder.state()).toBe("paused");
  await recorder.resume();
  expect(states).toEqual(["recording", "paused", "recording"]);
  await recorder.stop();
});

test("a failure pauses the recording and reaches onError until it is removed", async () => {
  const backend = memoryBackend();
  const recorder = new Recorder({ backend });
  const errors: RecorderError[] = [];
  const off = recorder.onError((error) => errors.push(error));
  await recorder.start({});
  backend.fail("ERR_MICROPHONE_NOT_AVAILABLE");
  expect(recorder.state()).toBe("paused");
  expect(errors.map((error) => error.code)).toEqual(["ERR_MICROPHONE_NOT_AVAILABLE"]);
  off();
  backend.fail("ERR_MICROPHONE_BACKEND");
  expect(errors.length).toBe(1);
  await recorder.cancel();
  expect(backend.interrupt()).toBe(false);
  expect(recorder.state()).toBe("idle");
});

test("the device and background options reach the backend", async () => {
  const backend = memoryBackend();
  const recorder = new Recorder({ backend });
  await recorder.start({ deviceId: "usb-mic", background: true });
  expect(backend.lastConfig()?.deviceId).toBe("usb-mic");
  expect(backend.lastConfig()?.background).toBe(true);
  await recorder.stop();
});

test("an empty device id is refused before the backend is asked", async () => {
  const backend = memoryBackend();
  const recorder = new Recorder({ backend });
  await expect(recorder.start({ deviceId: " " })).rejects.toMatchObject({
    code: "ERR_MICROPHONE_INVALID_ARGUMENT",
  });
  expect(backend.starts()).toBe(0);
});
