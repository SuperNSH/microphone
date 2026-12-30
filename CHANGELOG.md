# Changelog

## [0.6.2] - 2026-12-30

- Require NSH 0.12.0.

## [0.6.1] - 2026-12-29

Fixed:

- On macOS, `deviceId` (`device_id`) works in debug builds. Starting with a chosen microphone failed there, and the recorder then answered `ERR_MICROPHONE_IN_PROGRESS`. Release builds were not affected.

## [0.6.0] - 2026-12-28

Breaking on Linux: compressed files (AAC, AMR, FLAC, Opus, Vorbis) need the `gstreamer` feature, which is off by default. Without it such a start fails with `ERR_MICROPHONE_FORMAT_NOT_SUPPORTED`, and `isEncoderSupported` answers false. WAV files and streams need no feature. With the feature, building and running need GStreamer installed.

Added:

- Recording in the browser. A file output resolves to a blob URL.
- `deviceId` (`device_id`) picks an input from `listInputDevices`.
- `background` keeps recording with the app in the background on iOS and Android, behind the `background` feature.
- `onError` (`on_error`) reports a recording that lost its input.
- Compressed files: AAC, AMR, FLAC and Opus on Apple and Android, AAC and FLAC on Windows, GStreamer encoders on Linux. What a device can encode varies: ask `isEncoderSupported`.
- Rust backends can implement `open` and `supports`; `BackendEvent` and `EventSink` are public. TSX backends can implement `supports(config)`.

Changed:

- A relative file path is saved in the app's data directory.
- Files are written while recording, and a WAV header is kept current.
- An interruption or a lost device pauses the recording.
- `dispose` ends only that recorder's recording.
- `listInputDevices` returns the system's devices and ids. On iOS it leaves the app's audio session category as it was.
- On Android, `pause` releases the microphone and permission prompts go through NSH.
- On iOS, Bluetooth headsets can be the input.
- Sample rate conversion filters out tones above the new band.
- A stream starts even when no encoder is installed.
- TSX errors keep the message of the native error.
- Automatic restarts after a lost input are counted per burst, not over the whole recording.

Fixed:

- Recording no longer crashes on macOS and iOS before 27.
- An iOS interruption stays paused when the engine also reports a configuration change.
- On Android, `resume` opens the microphone again. Restarting the stopped recorder crashed the audio service on some phones.

## [0.5.0] - 2026-12-27

- Require NSH 0.11.1.

## [0.4.0] - 2026-12-24

- Require NSH 0.11.0.

## [0.3.0] - 2026-12-18

- Require NSH 0.10.0.

## [0.2.0] - 2026-12-09

- Move the crate to the repository root and the TypeScript module to `tsx/`, with `examples/demo`, `examples/tsx-app` and `examples/rust-app`.
- Declare `NSMicrophoneUsageDescription`, the macOS audio-input entitlement and `android.permission.RECORD_AUDIO` in `package.metadata.nsh`.
- Build and test the Rust example, package the demo for all nine targets, and publish the latest demo release and Pages site from CI.
- Require NSH 0.9.
- CI run [48341535371](https://github.com/SuperNSH/microphone/actions/runs/48341535371) passed every Linux, Windows, Android and web job; with GitHub's macOS runners unavailable, the macOS and iOS jobs' commands passed locally on 2026-12-09.

## [0.1.0] - 2026-11-24

- First release on crates.io.
