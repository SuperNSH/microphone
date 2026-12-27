import type { RecorderError } from "./errors";
import type { Amplitude, AudioChunk, Encoder, InputDevice, PermissionState, RecordConfig, StoppedRecording } from "./options";

export interface ChunkSink {
  (chunk: AudioChunk): void;
}

export type BackendEvent = { kind: "interrupted" } | { kind: "failed"; error: RecorderError };

export interface EventSink {
  (event: BackendEvent): void;
}

export interface RecorderBackend {
  checkPermissions(): Promise<PermissionState>;
  requestPermissions(): Promise<PermissionState>;
  listInputDevices(): Promise<InputDevice[]>;
  isEncoderSupported(encoder: Encoder): Promise<boolean>;
  supports?(config: RecordConfig): Promise<boolean>;
  start(config: RecordConfig, sink: ChunkSink, events?: EventSink): Promise<void>;
  pause(): Promise<void>;
  resume(): Promise<void>;
  amplitude(): Promise<Amplitude>;
  stop(): Promise<StoppedRecording>;
  cancel(): Promise<void>;
  dispose(): Promise<void>;
}
