import type { Amplitude, AudioChunk, Encoder, InputDevice, PermissionState, RecordConfig, StoppedRecording } from "./options";

export interface ChunkSink {
  (chunk: AudioChunk): void;
}

export interface RecorderBackend {
  checkPermissions(): Promise<PermissionState>;
  requestPermissions(): Promise<PermissionState>;
  listInputDevices(): Promise<InputDevice[]>;
  isEncoderSupported(encoder: Encoder): Promise<boolean>;
  start(config: RecordConfig, sink: ChunkSink): Promise<void>;
  pause(): Promise<void>;
  resume(): Promise<void>;
  amplitude(): Promise<Amplitude>;
  stop(): Promise<StoppedRecording>;
  cancel(): Promise<void>;
  dispose(): Promise<void>;
}
