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

Set the encoder. The default is `aacLc`, which no platform backend can encode yet, so a start without it fails.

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
| iOS | AVAudioEngine input tap | WAV and PCM |
| macOS | AVAudioEngine input tap | WAV and PCM |
| Windows | cpal (WASAPI) | WAV and PCM |
| Linux | cpal (ALSA) | WAV and PCM |
| Android | `AudioRecord` over JNI | WAV and PCM |
| Web | none | `ERR_MICROPHONE_NOT_AVAILABLE` |

The platform code is compiled and linted in CI. It has not been run against a real microphone there.

## Limits

- Only `wav` and `pcm16bits` are supported. Both write a WAV header to files. Every other encoder fails with `ERR_MICROPHONE_FORMAT_NOT_SUPPORTED`.
- File recordings are held in memory and written when you call `stop`.
- The default input device is always used. You can list devices but not pick one.
- There is one platform recorder per app. Only one recording runs at a time, and calling `dispose` ends it for the rest of the process.
- On iOS, an interruption such as a phone call stops capture for that recording. `resume` does not restart it. Stop to keep what was captured.
- On Windows and Linux the permission check always answers granted. On macOS it answers granted when an input exists.

## Next

- [Recording](/microphone/latest/docs/guides/recording/)
- [Streaming and levels](/microphone/latest/docs/guides/streaming-and-levels/)
- [API reference](/microphone/latest/docs/api/rust-and-tsx/)
