import { NativeRecorder, type NativeRecordConfig } from "nsh-microphone/native";
import type { ChunkSink, EventSink, RecorderBackend } from "./backend";
import { asRecorderError, recorderError } from "./errors";
import type { Amplitude, Encoder, InputDevice, PermissionState, RecordConfig, StoppedRecording } from "./options";

export function rustBackend(): RecorderBackend {
  return new RustBackend();
}

function nativeConfig(config: RecordConfig): NativeRecordConfig {
  const native: NativeRecordConfig = {};
  if (config.sampleRate !== undefined) native.sampleRate = config.sampleRate;
  if (config.channels !== undefined) native.channels = config.channels;
  if (config.bitRate !== undefined) native.bitRate = config.bitRate;
  if (config.encoder !== undefined) native.encoder = config.encoder;
  if (config.output?.kind === "file") native.path = config.output.path;
  if (config.deviceId !== undefined) native.deviceId = config.deviceId;
  if (config.background !== undefined) native.background = config.background;
  return native;
}

class RustBackend implements RecorderBackend {
  private readonly native = new NativeRecorder();
  private stopChunks: (() => void) | null = null;
  private stopEvents: (() => void) | null = null;

  checkPermissions(): Promise<PermissionState> {
    return this.settle(async () => (await this.native.checkPermissions()) as PermissionState);
  }

  requestPermissions(): Promise<PermissionState> {
    return this.settle(async () => (await this.native.requestPermissions()) as PermissionState);
  }

  listInputDevices(): Promise<InputDevice[]> {
    return this.settle(async () => {
      const devices = await this.native.listInputDevices();
      return devices.map((device) => ({ id: device.id, label: device.label ?? undefined }));
    });
  }

  isEncoderSupported(encoder: Encoder): Promise<boolean> {
    return this.settle(() => this.native.isEncoderSupported(encoder));
  }

  supports(config: RecordConfig): Promise<boolean> {
    return this.settle(() => this.native.supports(nativeConfig(config)));
  }

  start(config: RecordConfig, sink: ChunkSink, events?: EventSink): Promise<void> {
    return this.settle(async () => {
      this.endListeners();
      if (events !== undefined) {
        this.stopEvents = this.native.onEvent((event) =>
          events(
            event.kind === "interrupted"
              ? { kind: "interrupted" }
              : { kind: "failed", error: asRecorderError(event) },
          ),
        );
      }
      if ((config.output?.kind ?? "stream") === "stream") {
        this.stopChunks = this.native.onChunk((chunk) =>
          sink({ data: Int16Array.from(chunk.data), sampleRate: chunk.sampleRate, channels: chunk.channels }),
        );
      }
      try {
        await this.native.start(nativeConfig(config));
      } catch (error) {
        this.endListeners();
        throw error;
      }
    });
  }

  pause(): Promise<void> {
    return this.settle(async () => this.native.pause());
  }

  resume(): Promise<void> {
    return this.settle(async () => this.native.resume());
  }

  amplitude(): Promise<Amplitude> {
    return this.settle(() => this.native.amplitude());
  }

  stop(): Promise<StoppedRecording> {
    return this.settle(async () => {
      const stopped = await this.native.stop();
      this.endListeners();
      return { path: stopped.path ?? null, durationMs: stopped.durationMs ?? null };
    });
  }

  cancel(): Promise<void> {
    return this.settle(async () => {
      try {
        await this.native.cancel();
      } finally {
        this.endListeners();
      }
    });
  }

  dispose(): Promise<void> {
    return this.settle(async () => {
      try {
        await this.native.release();
      } finally {
        this.endListeners();
      }
    });
  }

  private endListeners(): void {
    const chunks = this.stopChunks;
    const events = this.stopEvents;
    this.stopChunks = null;
    this.stopEvents = null;
    chunks?.();
    events?.();
  }

  private async settle<T>(operation: () => Promise<T>): Promise<T> {
    try {
      return await operation();
    } catch (error) {
      throw asRecorderError(error);
    }
  }
}
