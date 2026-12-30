---
title: Recording
summary: Permissions, the recorder states, pause and cancel, errors and tests.
---

## States

A recorder is idle, recording or paused. `pause` works only while recording and `resume` only while paused. `stop` and `cancel` work in either. A call that does not fit the state fails with `ERR_MICROPHONE_INVALID_STATE`.

```tsx
import { Recorder } from "nsh-microphone";

export async function pauseAndDiscard(recorder: Recorder) {
  const unsubscribe = recorder.onStateChanged((state) => console.log(state));
  await recorder.start({ encoder: "wav" });
  await recorder.pause();
  await recorder.resume();
  await recorder.cancel();
  unsubscribe();
}
```
```rust
use std::sync::Arc;

use nsh_microphone::{AudioChunk, Encoder, RecordConfig, Recorder, RecorderError};

pub async fn pause_and_discard(recorder: &Recorder) -> Result<(), RecorderError> {
    let _listener = recorder.on_state_changed(|state| println!("{state:?}"));
    let mut config = RecordConfig::default();
    config.encoder = Encoder::Wav;
    recorder
        .start(&config, Arc::new(|_: AudioChunk| {}))
        .await?;
    recorder.pause()?;
    recorder.resume()?;
    recorder.cancel().await
}
```

`cancel` discards the audio. A `stop` that is still waiting when you cancel fails with `ERR_MICROPHONE_CANCELLED`. In Rust, keep the `Subscription` alive; dropping it stops the listener.

## Configuration

| Field | Default | Rule |
|---|---|---|
| `encoder` | `aacLc` | `wav` and `pcm16bits` work everywhere; ask `isEncoderSupported` before a compressed one |
| `sampleRate` / `sample_rate` | 44100 | Not zero |
| `channels` | 1 | 1 or 2 |
| `bitRate` / `bit_rate` | 128000 | Not used for PCM |
| `output` | stream | A file path must not be blank |

Pass an absolute path your app can write to. A relative path is saved in the app's data directory. On the web no file is written: `output.path` is ignored, `stop` returns a `blob:` URL, and `fetch` reads the bytes. Each file recording creates a new URL that holds its bytes in memory until you call `URL.revokeObjectURL(path)`. `background` is accepted and ignored on the web.

## Availability

This helper reports the permission state and whether there is an input device, and checks again when the app becomes active. Call it inside a component.

```tsx
import { Text } from "nsh";
import { useMicrophoneAvailability } from "nsh-microphone";

export function MicrophoneStatus() {
  const microphone = useMicrophoneAvailability();

  function label() {
    const state = microphone.state();
    if (state.status === "ready") return state.availability.permission;
    if (state.status === "failed") return state.error.code;
    return "checking";
  }

  return <Text>{label()}</Text>;
}
```
```rust
use nsh_core::prelude::*;
use nsh_microphone::{AvailabilityState, use_microphone_availability};

pub fn microphone_status() -> impl IntoElement {
    let microphone = use_microphone_availability();
    text(move || match microphone.state() {
        AvailabilityState::Checking => "checking".to_owned(),
        AvailabilityState::Ready(availability) => availability.permission.name().to_owned(),
        AvailabilityState::Failed(error) => error.code().to_owned(),
    })
}
```

## Test without a microphone

```tsx
import { Recorder } from "nsh-microphone";
import { memoryBackend } from "nsh-microphone/memory";

export function denied() {
  const backend = memoryBackend({ permission: "denied" });
  return new Recorder({ backend });
}
```
```rust
use nsh_microphone::{FakeBackend, PermissionState, Recorder};

pub fn denied() -> Recorder {
    let backend = FakeBackend::new();
    backend.set_check_permissions(Ok(PermissionState::Denied));
    Recorder::with_backend(backend)
}
```

A `start` on either fails with `ERR_MICROPHONE_PERMISSION_DENIED`. `FakeBackend` is `Clone`, so keep a clone to script it after you hand it over. Both test backends report `recording.m4a` as the path from `stop`, whatever output you asked for.
