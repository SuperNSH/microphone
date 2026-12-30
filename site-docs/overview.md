---
title: Overview & Installation
summary: Record to a WAV file or a PCM stream, with level metering, from Native Shell Rust and TSX apps.
---

## What it is

`nsh-microphone` records audio in Native Shell apps. It writes a WAV file or hands you 16-bit PCM chunks while recording, reports the input level, and uses the same state machine and error codes in Rust and TSX. It is a supernsh library, built for voice notes and level meters rather than speech-to-text.

## Installation

In your app's directory:

```bash
nsh add nsh-microphone
```

For a Rust app:

```bash
cargo add nsh-microphone
```

The required NSH release is listed in [`nsh.json`](https://github.com/SuperNSH/microphone/blob/master/nsh.json). The crate declares the microphone usage string and audio-input entitlement for Apple, and `RECORD_AUDIO` for Android.

## Quick start

Set the encoder. The default is `aacLc`, which not every platform can write to a file, so set `encoder: "wav"` to record everywhere.

```tsx
import { Recorder } from "nsh-microphone";

const recorder = new Recorder();

export async function startNote(path: string) {
  await recorder.start({ encoder: "wav", output: { kind: "file", path } });
}

export async function finishNote() {
  const { path, durationMs } = await recorder.stop();
  return { path, durationMs };
}
```
```rust
use std::sync::Arc;

use nsh_microphone::{AudioChunk, Encoder, Output, RecordConfig, Recorder, RecorderError};

pub async fn start_note(recorder: &Recorder, path: String) -> Result<(), RecorderError> {
    let mut config = RecordConfig::default();
    config.encoder = Encoder::Wav;
    config.output = Output::File { path };
    recorder.start(&config, Arc::new(|_: AudioChunk| {})).await
}

pub async fn finish_note(recorder: &Recorder) -> Result<Option<String>, RecorderError> {
    let stopped = recorder.stop().await?;
    Ok(stopped.path)
}
```

`start` asks for permission itself if it has not been decided. Get a recorder in Rust with `Recorder::new()`.

## Platform support

| Platform | Backend | Recording |
|---|---|---|
| iOS | AVAudioEngine input tap | WAV, PCM and AAC, AMR, FLAC and Opus |
| macOS | AVAudioEngine input tap | WAV, PCM and AAC, AMR, FLAC and Opus |
| Windows | cpal (WASAPI) | WAV, PCM and AAC and FLAC |
| Linux | cpal (ALSA) | WAV, PCM and GStreamer encoders (`gstreamer` feature) |
| Android | `AudioRecord` over JNI | WAV, PCM and AAC, AMR, FLAC and Opus |
| Web | AudioWorklet and MediaRecorder in the browser | WAV, PCM and browser-supported compressed encoders; file output is a `blob:` URL |

CI compiles and lints the platform code, and its `device-web` job records in headless Chrome with a fake microphone. Real hardware, real permission prompts, Firefox and Safari are unverified.

## Limits

- `wav` and `pcm16bits` work on every platform, both with a WAV header in files. Native backends also write compressed files where the device has an encoder: AAC, AMR, FLAC and Opus on Apple and Android, AAC and FLAC on Windows, and GStreamer encoders on Linux with the `gstreamer` feature. What a device can encode varies, so ask `isEncoderSupported`.
- The web backend also supports `aacLc`, `opus` and `vorbis` when the browser can record them; call `isEncoderSupported` before choosing one. Other encoders fail with `ERR_MICROPHONE_FORMAT_NOT_SUPPORTED`.
- Native platforms write files while recording. On the web, `output.path` is ignored and `stop` returns a `blob:` URL instead of writing a file; fetch the URL to read the bytes. Each file recording creates a new URL that holds its bytes in memory until you call `URL.revokeObjectURL(path)`.
- `background` is accepted and ignored on the web.
- The web needs a secure context (HTTPS or localhost) for microphone capture and AudioWorklet.
- `deviceId` (`device_id`) picks an input from `listInputDevices`; without it the default input is used.
- There is one platform recorder per app. Only one recording runs at a time, and `dispose` ends only that recorder's recording.
- An interruption or a lost device pauses the recording. Call `resume` to continue it, or `stop` to keep what was captured.
- On Linux the permission check always answers granted. On Windows it answers denied only when the privacy settings block the microphone.

## Next

- [Recording](/microphone/latest/docs/guides/recording/)
- [Streaming and levels](/microphone/latest/docs/guides/streaming-and-levels/)
- [API reference](/microphone/latest/docs/api/rust-and-tsx/)
