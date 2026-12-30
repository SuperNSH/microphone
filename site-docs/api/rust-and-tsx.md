---
title: Rust & TSX API
summary: Public exports of nsh-microphone in Rust and TSX.
---

## TSX exports

From `"nsh-microphone"`:

- **Classes**: `Recorder`, `RecorderError`.
- **Functions**: `rustBackend`, `memoryBackend`, `useMicrophoneAvailability`, `asRecorderError`, `recorderError`.
- **Backend types**: `RecorderBackend`, `ChunkSink`.
- **Data types**: `RecordConfig`, `Encoder`, `Output`, `PermissionState`, `InputDevice`, `Amplitude`, `AudioChunk`, `StoppedRecording`, `RecordingState`, `RecorderErrorCode`.
- **Availability types**: `Availability`, `AvailabilityState`, `MicrophoneAvailability`, `UseMicrophoneAvailabilityOptions`.
- **Memory types**: `MemoryRecorder`, `MemoryRecorderConfig`.

From `"nsh-microphone/rust"`: `rustBackend`. From `"nsh-microphone/memory"`: `memoryBackend`, `MemoryRecorder`, `MemoryRecorderConfig`.

`new Recorder({ backend? })` uses `rustBackend()` when you pass no backend. On the web the same `rustBackend()` calls the crate compiled to WebAssembly; file output stops with a `blob:` URL instead of writing the requested path.

| `Recorder` method | Purpose |
|---|---|
| `checkPermissions`, `requestPermissions` | Permission state |
| `listInputDevices`, `isEncoderSupported(encoder)` | Capabilities |
| `start(config, onChunk?)`, `pause`, `resume`, `stop`, `cancel`, `dispose` | Recording |
| `state`, `isRecording`, `isPaused`, `onStateChanged` | State |
| `amplitude`, `onAmplitudeChanged(ms, listener)` | Levels |

## Rust exports (`nsh_microphone`)

- **Recorder**: `Recorder`, `RecordingState`, `Subscription`.
- **Availability**: `use_microphone_availability`, `use_microphone_availability_for`, `Availability`, `AvailabilityState`, `MicrophoneAvailability`.
- **Data types**: `RecordConfig`, `Encoder`, `Output`, `PermissionState`, `InputDevice`, `Amplitude`, `AudioChunk`, `StoppedRecording`.
- **Backend**: `Backend`, `BackendFuture`, `ChunkSink`, `FakeBackend`.
- **Errors**: `RecorderError`, `ErrorKind`.
- **Native module**: `NativeRecorder`, registered as `nsh-microphone/native`.

`Recorder` has `new`, `with_backend` and the TSX methods in snake case. `pause`, `resume` and `state` are synchronous. `RecordConfig` cannot be built with a struct literal outside the crate: start from `default()` and set fields.

## Error codes

| Code | Meaning |
|---|---|
| `ERR_MICROPHONE_NOT_AVAILABLE` | No recording here, or the recorder was disposed |
| `ERR_MICROPHONE_PERMISSION_DENIED` | Microphone access was refused |
| `ERR_MICROPHONE_CANCELLED` | The operation was cancelled |
| `ERR_MICROPHONE_IN_PROGRESS` | A recording is already running |
| `ERR_MICROPHONE_INVALID_STATE` | The call does not fit the current state |
| `ERR_MICROPHONE_INVALID_ARGUMENT` | An argument is empty or not allowed |
| `ERR_MICROPHONE_FORMAT_NOT_SUPPORTED` | Unsupported encoder or format |
| `ERR_MICROPHONE_BACKEND` | The platform audio service failed |

Source: [`tsx/index.ts`](https://github.com/SuperNSH/microphone/blob/master/tsx/index.ts) and [`src/lib.rs`](https://github.com/SuperNSH/microphone/blob/master/src/lib.rs).
