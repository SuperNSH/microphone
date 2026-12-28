import { mount, platform, signal, Text, View } from "nsh";
import { readFile } from "fs/promises";
import { asRecorderError, Recorder, type AudioChunk, type Encoder, type RecordConfig } from "nsh-microphone";

const lines = signal<string[]>([]);
const finished = signal(false);
const recorder = new Recorder();

const ALL: Encoder[] = ["aacLc", "aacEld", "aacHe", "amrNb", "amrWb", "flac", "opus", "pcm16bits", "vorbis", "wav"];

const APPLE: Encoder[] = ["aacLc", "aacEld", "aacHe", "flac", "opus", "wav", "pcm16bits"];
const ANDROID: Encoder[] = ["aacLc", "aacEld", "aacHe", "amrNb", "amrWb", "flac", "wav", "pcm16bits"];
// why: Google's emulator image of Android 10 has no Opus encoder.
const ANDROID_10 = 29;
const REQUIRED: Record<string, Encoder[]> = {
  android: Number(platform.version) > ANDROID_10 ? [...ANDROID, "opus"] : ANDROID,
  ios: APPLE,
  macos: APPLE,
  linux: ["aacLc", "flac", "opus", "vorbis", "wav", "pcm16bits"],
  windows: ["aacLc", "flac", "wav", "pcm16bits"],
  web: ["opus", "wav", "pcm16bits"],
};

const web = platform.os === "web";
const hasInput = platform.os !== "windows";

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

function note(line: string) {
  lines.set([...lines(), line]);
  console.log(line);
}

function expect(truth: boolean, detail: string) {
  if (!truth) throw new Error(detail);
}

async function check(name: string, body: () => Promise<string | void>) {
  const started = Date.now();
  try {
    const timeout = sleep(60000).then(() => {
      throw new Error("timed out");
    });
    const detail = await Promise.race([body(), timeout]);
    note(`ok ${name}${detail ? ` ${detail}` : ""}`);
  } catch (error) {
    const { code, message } = error as { code?: string; message: string };
    note(`FAIL ${name}: ${code ? `${code} ${message}` : message} [${started}..${Date.now()}]`);
  }
  if (recorder.state() !== "idle") await recorder.cancel().catch(() => {});
}

async function record(config: RecordConfig, ms: number, on: Recorder = recorder) {
  let chunks = 0;
  let samples = 0;
  await on.start(config, (chunk: AudioChunk) => {
    chunks += 1;
    samples += chunk.data.length;
  });
  await sleep(ms);
  const stopped = await on.stop();
  return { ...stopped, chunks, samples };
}

async function refusal(config: RecordConfig): Promise<string> {
  try {
    await recorder.start(config);
  } catch (error) {
    return asRecorderError(error).code;
  }
  await recorder.cancel();
  return "started";
}

async function bytes(path: string): Promise<Uint8Array> {
  if (!web) return readFile(path);
  const response = await fetch(path);
  return new Uint8Array(await response.arrayBuffer());
}

const ascii = (data: Uint8Array, from: number, to: number) => String.fromCharCode(...data.slice(from, to));

function container(data: Uint8Array): string {
  if (ascii(data, 0, 4) === "RIFF" && ascii(data, 8, 12) === "WAVE") return "wav";
  if (ascii(data, 4, 8) === "ftyp") return "mp4";
  if (ascii(data, 0, 4) === "fLaC") return "flac";
  if (ascii(data, 0, 4) === "OggS") return "ogg";
  if (ascii(data, 0, 4) === "caff") return "caf";
  if (ascii(data, 0, 5) === "#!AMR") return "amr";
  if (data[0] === 0x1a && data[1] === 0x45 && data[2] === 0xdf && data[3] === 0xa3) return "webm";
  return `unknown ${Array.from(data.slice(0, 8)).join(",")}`;
}

function expectedContainers(encoder: Encoder): string[] {
  if (encoder === "wav" || encoder === "pcm16bits") return ["wav"];
  if (encoder === "flac") return ["flac"];
  if (encoder === "opus") return web ? ["webm", "ogg", "mp4"] : platform.os === "ios" || platform.os === "macos" ? ["caf"] : ["ogg"];
  if (encoder === "vorbis") return ["ogg", "webm"];
  if (encoder === "amrNb" || encoder === "amrWb") return ["mp4", "amr"];
  return ["mp4"];
}

const EXTENSION: Record<Encoder, string> = {
  aacLc: "m4a",
  aacEld: "m4a",
  aacHe: "m4a",
  amrNb: "3gp",
  amrWb: "3gp",
  flac: "flac",
  opus: "opus",
  pcm16bits: "wav",
  vorbis: "ogg",
  wav: "wav",
};

async function captureChecks() {
  await check("permission is granted", async () => {
    const state = await recorder.requestPermissions();
    expect(state === "granted", state);
  });

  let firstDevice = "";
  await check("the microphone is listed", async () => {
    const devices = await recorder.listInputDevices();
    firstDevice = devices[0]?.id ?? "";
    expect(devices.length > 0, "no devices");
    expect(new Set(devices.map((device) => device.id)).size === devices.length, "ids repeat");
    expect(!devices.some((device) => device.id === "default-input"), "a made-up device is listed");
    return devices.map((device) => `${device.id}=${device.label}`).join(" | ");
  });

  await check("start({}) streams", async () => {
    const take = await record({}, 1500);
    expect(take.path === null, `path ${take.path}`);
    expect(take.chunks > 0, "no chunks");
    expect(take.samples > 22050, `samples ${take.samples}`);
    expect((take.durationMs ?? 0) >= 700, `duration ${take.durationMs}`);
    return `${take.durationMs}ms ${take.chunks} chunks`;
  });

  await check("a relative file is saved with the default encoder", async () => {
    const config: RecordConfig = { output: { kind: "file", path: "note.m4a" } };
    if (web && !(await recorder.isEncoderSupported("aacLc"))) {
      const code = await refusal(config);
      expect(code === "ERR_MICROPHONE_FORMAT_NOT_SUPPORTED", code);
      return "no AAC in this browser";
    }
    const take = await record(config, 1500);
    const path = take.path ?? "";
    expect(web ? path.startsWith("blob:") : path.endsWith("note.m4a") && path !== "note.m4a", `path ${path}`);
    expect((take.durationMs ?? 0) >= 700, `duration ${take.durationMs}`);
    const data = await bytes(path);
    expect(container(data) === "mp4", container(data));
    expect(data.length > 1000, `bytes ${data.length}`);
    return `${data.length} bytes ${path}`;
  });

  await check("a wav file keeps the samples", async () => {
    const output = { kind: "file", path: "takes/note.wav" } as const;
    const take = await record({ sampleRate: 16000, encoder: "wav", output }, 1500);
    const data = await bytes(take.path ?? "");
    expect(container(data) === "wav", container(data));
    const frames = (data.length - 44) / 2;
    const expected = ((take.durationMs ?? 0) * 16000) / 1000;
    expect(Math.abs(frames - expected) < 1600, `frames ${frames} duration ${take.durationMs}`);
    expect(frames > 8000, `frames ${frames}`);
  });

  const supported: Encoder[] = [];
  for (const encoder of ALL) {
    await check(`encoder ${encoder}`, async () => {
      const available = await recorder.isEncoderSupported(encoder);
      const config: RecordConfig = { encoder, output: { kind: "file", path: `enc-${encoder}.${EXTENSION[encoder]}` } };
      if (!available) {
        expect(!(REQUIRED[platform.os] ?? []).includes(encoder), "not supported here");
        const code = await refusal(config);
        expect(code === "ERR_MICROPHONE_FORMAT_NOT_SUPPORTED", code);
        return "unsupported";
      }
      supported.push(encoder);
      const take = await record(config, 1000);
      const data = await bytes(take.path ?? "");
      expect(expectedContainers(encoder).includes(container(data)), container(data));
      expect(data.length > 200, `bytes ${data.length}`);
      expect((take.durationMs ?? 0) >= 500, `duration ${take.durationMs}`);
      return `${container(data)} ${data.length} bytes ${take.durationMs}ms`;
    });
  }

  await check("pause leaves its time out of the take", async () => {
    let samples = 0;
    await recorder.start({}, (chunk: AudioChunk) => {
      samples += chunk.data.length;
    });
    await sleep(700);
    await recorder.pause();
    await sleep(2000);
    const before = samples;
    await recorder.resume();
    let interrupted = false;
    for (let waited = 0; samples === before && waited < 10000; waited += 100) {
      await sleep(100);
      if (recorder.state() === "paused") {
        interrupted = true;
        await recorder.resume();
      }
    }
    expect(samples > before, "no sound after resume");
    await sleep(700);
    const take = await recorder.stop();
    const ms = take.durationMs ?? 0;
    expect(ms > 800 && ms < 2300, `duration ${ms}`);
    return `${ms}ms${interrupted ? " after an interruption" : ""}`;
  });

  if (!web) {
    await check("an unwritable path fails at start", async () => {
      const code = await refusal({ encoder: "wav", output: { kind: "file", path: "/nsh-microphone-missing/dir/x.wav" } });
      expect(code === "ERR_MICROPHONE_BACKEND", code);
    });
  }

  await check("a background recording starts and stops", async () => {
    const take = await record({ background: true, encoder: "wav", output: { kind: "file", path: "background.wav" } }, 1200);
    expect((take.durationMs ?? 0) >= 500, `duration ${take.durationMs}`);
  });

  await check("a listed device can be chosen", async () => {
    const take = await record({ deviceId: firstDevice }, 800);
    expect((take.durationMs ?? 0) >= 300, `duration ${take.durationMs}`);
  });

  await check("an unknown device is refused", async () => {
    const code = await refusal({ deviceId: "no-such-device" });
    expect(code === "ERR_MICROPHONE_NOT_AVAILABLE", code);
  });

  await check("dispose ends only its own recorder", async () => {
    const other = new Recorder();
    await other.dispose();
    const take = await record({}, 600);
    expect((take.durationMs ?? 0) >= 200, `duration ${take.durationMs}`);
  });
}

async function run() {
  note(`platform ${platform.os}`);
  if (hasInput) {
    await captureChecks();
  } else {
    await check("no input device is an honest answer", async () => {
      const devices = await recorder.listInputDevices();
      if (devices.length > 0) return "a device exists";
      const code = await refusal({});
      const denied =
        code === "ERR_MICROPHONE_PERMISSION_DENIED" &&
        platform.os === "windows" &&
        (await recorder.checkPermissions()) === "denied";
      expect(code === "ERR_MICROPHONE_NOT_AVAILABLE" || denied, code);
      return code;
    });
    for (const encoder of ALL) {
      await check(`encoder ${encoder}`, async () => {
        const available = await recorder.isEncoderSupported(encoder);
        expect(available || !(REQUIRED[platform.os] ?? []).includes(encoder), "not supported here");
        return available ? "supported" : "unsupported";
      });
    }
  }
  finished.set(true);
}

const failures = () => lines().filter((line) => line.startsWith("FAIL "));
const passes = () => lines().filter((line) => !line.startsWith("FAIL "));

function App() {
  run();
  return (
    <View class="flex-1 gap-1 p-4">
      {finished() ? (
        <Text testID="finished" class="text-foreground">
          {`finished, ${failures().length} failed`}
        </Text>
      ) : null}
      {failures().map((line) => (
        <Text class="text-foreground">{line}</Text>
      ))}
      {passes().map((line) => (
        <Text class="text-foreground">{line}</Text>
      ))}
    </View>
  );
}

mount(App);
