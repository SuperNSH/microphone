export type Encoder =
  | "aacLc"
  | "aacEld"
  | "aacHe"
  | "amrNb"
  | "amrWb"
  | "flac"
  | "opus"
  | "pcm16bits"
  | "vorbis"
  | "wav";

export type PermissionState = "granted" | "denied" | "undetermined";

export type Output = { kind: "file"; path: string } | { kind: "stream" };

export interface RecordConfig {
  sampleRate?: number;
  channels?: number;
  bitRate?: number;
  encoder?: Encoder;
  output?: Output;
  deviceId?: string;
  background?: boolean;
}

export interface InputDevice {
  id: string;
  label?: string;
}

export interface Amplitude {
  average: number;
  peak: number;
}

export interface StoppedRecording {
  path: string | null;
  durationMs: number | null;
}

export interface AudioChunk {
  data: Int16Array;
  sampleRate: number;
  channels: number;
}
