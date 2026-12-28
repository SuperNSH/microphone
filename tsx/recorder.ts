import type { BackendEvent, ChunkSink, RecorderBackend } from "./backend";
import { asRecorderError, recorderError, type RecorderError, type RecorderErrorCode } from "./errors";
import type { Amplitude, Encoder, InputDevice, PermissionState, RecordConfig, StoppedRecording } from "./options";
import { rustBackend } from "./rust";

export type RecordingState = "idle" | "recording" | "paused";

const MIN_AMPLITUDE_INTERVAL_MS = 10;

type Optional = "deviceId" | "background";

type ResolvedConfig = Required<Omit<RecordConfig, Optional>> & Pick<RecordConfig, Optional>;

type StopOutcome = { ok: true; recording: StoppedRecording } | { ok: false; error: RecorderError };

function resolveConfig(config: RecordConfig): ResolvedConfig {
  const resolved: ResolvedConfig = {
    sampleRate: config.sampleRate ?? 44100,
    channels: config.channels ?? 1,
    bitRate: config.bitRate ?? 128000,
    encoder: config.encoder ?? "aacLc",
    output: config.output ?? { kind: "stream" },
  };
  if (config.deviceId !== undefined) resolved.deviceId = config.deviceId;
  if (config.background !== undefined) resolved.background = config.background;
  return resolved;
}

function configRefusal(config: ResolvedConfig): RecorderErrorCode | null {
  if (config.sampleRate === 0) return "ERR_MICROPHONE_INVALID_ARGUMENT";
  if (config.channels === 0 || config.channels > 2) return "ERR_MICROPHONE_INVALID_ARGUMENT";
  if (config.bitRate === 0 && config.encoder !== "pcm16bits" && config.encoder !== "wav") {
    return "ERR_MICROPHONE_INVALID_ARGUMENT";
  }
  if (config.deviceId !== undefined && config.deviceId.trim() === "") {
    return "ERR_MICROPHONE_INVALID_ARGUMENT";
  }
  if (config.output.kind === "file" && config.output.path.trim() === "") {
    return "ERR_MICROPHONE_INVALID_ARGUMENT";
  }
  return null;
}

export class Recorder {
  private readonly backend: RecorderBackend;
  private current: RecordingState = "idle";
  private busy = false;
  private stopping = false;
  private disposed = false;
  private generation = 0;
  private takes = 0;
  private readonly errorListeners = new Set<(error: RecorderError) => void>();
  private stopSettler: ((error: RecorderError) => void) | null = null;
  private readonly stateListeners = new Set<(state: RecordingState) => void>();

  constructor(options: { backend?: RecorderBackend } = {}) {
    this.backend = options.backend ?? rustBackend();
  }

  state(): RecordingState {
    return this.current;
  }

  isRecording(): boolean {
    return this.current === "recording";
  }

  isPaused(): boolean {
    return this.current === "paused";
  }

  onStateChanged(listener: (state: RecordingState) => void): () => void {
    const entry = (state: RecordingState) => listener(state);
    this.stateListeners.add(entry);
    return () => {
      this.stateListeners.delete(entry);
    };
  }

  onError(listener: (error: RecorderError) => void): () => void {
    const entry = (error: RecorderError) => listener(error);
    this.errorListeners.add(entry);
    return () => {
      this.errorListeners.delete(entry);
    };
  }

  onAmplitudeChanged(intervalMs: number, listener: (amplitude: Amplitude) => void): () => void {
    const every = Math.max(MIN_AMPLITUDE_INTERVAL_MS, Number.isFinite(intervalMs) ? intervalMs : 0);
    let live = true;
    let reading = false;
    const stop = () => {
      live = false;
      clearInterval(timer);
    };
    const timer = setInterval(() => {
      if (this.disposed) {
        stop();
        return;
      }
      if (this.current === "idle" || reading) return;
      reading = true;
      this.amplitude().then(
        (amplitude) => {
          reading = false;
          if (live && this.current !== "idle") listener(amplitude);
        },
        () => {
          reading = false;
        },
      );
    }, every);
    return stop;
  }

  async checkPermissions(): Promise<PermissionState> {
    if (this.disposed) throw recorderError("ERR_MICROPHONE_NOT_AVAILABLE");
    try {
      return await this.backend.checkPermissions();
    } catch (error) {
      throw asRecorderError(error);
    }
  }

  async requestPermissions(): Promise<PermissionState> {
    if (this.disposed) throw recorderError("ERR_MICROPHONE_NOT_AVAILABLE");
    try {
      return await this.backend.requestPermissions();
    } catch (error) {
      throw asRecorderError(error);
    }
  }

  async listInputDevices(): Promise<InputDevice[]> {
    if (this.disposed) throw recorderError("ERR_MICROPHONE_NOT_AVAILABLE");
    try {
      return await this.backend.listInputDevices();
    } catch (error) {
      throw asRecorderError(error);
    }
  }

  async isEncoderSupported(encoder: Encoder): Promise<boolean> {
    if (this.disposed) throw recorderError("ERR_MICROPHONE_NOT_AVAILABLE");
    try {
      return await this.backend.isEncoderSupported(encoder);
    } catch (error) {
      throw asRecorderError(error);
    }
  }

  async start(config: RecordConfig, onChunk?: ChunkSink): Promise<void> {
    const resolved = resolveConfig(config);
    const refusal = configRefusal(resolved);
    if (refusal !== null) throw recorderError(refusal);
    if (this.disposed) throw recorderError("ERR_MICROPHONE_NOT_AVAILABLE");
    await this.ensurePermission();
    if (this.disposed) throw recorderError("ERR_MICROPHONE_NOT_AVAILABLE");
    if (this.busy) throw recorderError("ERR_MICROPHONE_IN_PROGRESS");
    this.busy = true;
    this.setState("recording");
    let supported: boolean;
    try {
      supported =
        this.backend.supports === undefined
          ? await this.backend.isEncoderSupported(resolved.encoder)
          : await this.backend.supports(resolved);
    } catch (error) {
      this.releaseGate();
      throw asRecorderError(error);
    }
    if (!supported) {
      this.releaseGate();
      throw recorderError("ERR_MICROPHONE_FORMAT_NOT_SUPPORTED");
    }
    if (this.disposed) {
      this.releaseGate();
      throw recorderError("ERR_MICROPHONE_NOT_AVAILABLE");
    }
    const sink: ChunkSink = onChunk ?? (() => {});
    this.takes += 1;
    const take = this.takes;
    try {
      await this.backend.start(resolved, sink, (event) => this.receive(take, event));
    } catch (error) {
      this.releaseGate();
      throw asRecorderError(error);
    }
    if (this.disposed) {
      try {
        await this.backend.cancel();
      } catch {
      }
      this.releaseGate();
      throw recorderError("ERR_MICROPHONE_NOT_AVAILABLE");
    }
  }

  async pause(): Promise<void> {
    if (this.disposed) throw recorderError("ERR_MICROPHONE_NOT_AVAILABLE");
    if (this.current !== "recording") throw recorderError("ERR_MICROPHONE_INVALID_STATE");
    const attempt = this.generation;
    try {
      await this.backend.pause();
    } catch (error) {
      throw asRecorderError(error);
    }
    if (this.generation === attempt && this.current === "recording") this.setState("paused");
  }

  async resume(): Promise<void> {
    if (this.disposed) throw recorderError("ERR_MICROPHONE_NOT_AVAILABLE");
    if (this.current !== "paused") throw recorderError("ERR_MICROPHONE_INVALID_STATE");
    const attempt = this.generation;
    try {
      await this.backend.resume();
    } catch (error) {
      throw asRecorderError(error);
    }
    if (this.generation === attempt && this.current === "paused") this.setState("recording");
  }

  async amplitude(): Promise<Amplitude> {
    if (this.disposed) throw recorderError("ERR_MICROPHONE_NOT_AVAILABLE");
    if (this.current === "idle") throw recorderError("ERR_MICROPHONE_INVALID_STATE");
    try {
      return await this.backend.amplitude();
    } catch (error) {
      throw asRecorderError(error);
    }
  }

  stop(): Promise<StoppedRecording> {
    if (this.disposed) return Promise.reject(recorderError("ERR_MICROPHONE_NOT_AVAILABLE"));
    if (this.current === "idle" || this.stopping) {
      return Promise.reject(recorderError("ERR_MICROPHONE_INVALID_STATE"));
    }
    this.stopping = true;
    const attempt = this.generation;
    return new Promise<StoppedRecording>((resolve, reject) => {
      let settled = false;
      const settle = (outcome: StopOutcome) => {
        if (settled) return;
        settled = true;
        if (outcome.ok) resolve(outcome.recording);
        else reject(outcome.error);
      };
      const cancelledHere = (error: RecorderError) => settle({ ok: false, error });
      this.stopSettler = cancelledHere;
      this.backend.stop().then(
        (recording) => {
          if (this.stopSettler === cancelledHere) this.stopSettler = null;
          if (this.generation !== attempt) return;
          this.stopping = false;
          this.busy = false;
          this.setState("idle");
          settle({ ok: true, recording });
        },
        (error: unknown) => {
          if (this.stopSettler === cancelledHere) this.stopSettler = null;
          if (this.generation !== attempt) return;
          this.stopping = false;
          settle({ ok: false, error: asRecorderError(error) });
        },
      );
    });
  }

  async cancel(): Promise<void> {
    if (this.disposed) throw recorderError("ERR_MICROPHONE_NOT_AVAILABLE");
    if (this.current === "idle") throw recorderError("ERR_MICROPHONE_INVALID_STATE");
    this.abort();
    try {
      await this.backend.cancel();
    } catch (error) {
      throw asRecorderError(error);
    }
  }

  async dispose(): Promise<void> {
    if (this.disposed) throw recorderError("ERR_MICROPHONE_NOT_AVAILABLE");
    this.disposed = true;
    let cancelError: unknown = null;
    if (this.current !== "idle") {
      this.abort();
      try {
        await this.backend.cancel();
      } catch (error) {
        cancelError = error;
      }
    }
    try {
      await this.backend.dispose();
    } finally {
      this.disposed = true;
    }
    if (cancelError !== null) throw asRecorderError(cancelError);
  }

  private async ensurePermission(): Promise<void> {
    let permission: PermissionState;
    try {
      permission = await this.backend.checkPermissions();
      if (permission === "undetermined") permission = await this.backend.requestPermissions();
    } catch (error) {
      throw asRecorderError(error);
    }
    if (permission !== "granted") throw recorderError("ERR_MICROPHONE_PERMISSION_DENIED");
  }

  private receive(take: number, event: BackendEvent): void {
    if (this.disposed || !this.busy || this.takes !== take) return;
    this.setState("paused");
    if (event.kind !== "failed") return;
    for (const listener of [...this.errorListeners]) {
      try {
        listener(event.error);
      } catch {
      }
    }
  }

  private releaseGate(): void {
    this.busy = false;
    this.setState("idle");
  }

  private setState(next: RecordingState): void {
    if (this.current === next) return;
    this.current = next;
    for (const listener of [...this.stateListeners]) {
      try {
        listener(next);
      } catch {
      }
    }
  }

  private abort(): void {
    this.generation += 1;
    const settle = this.stopSettler;
    this.stopSettler = null;
    this.stopping = false;
    this.busy = false;
    this.setState("idle");
    settle?.(recorderError("ERR_MICROPHONE_CANCELLED"));
  }
}
