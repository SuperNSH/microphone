---
title: Streaming and Levels
summary: Receive PCM chunks while recording and drive a level meter.
---

## PCM chunks

Leave the output as a stream and pass a chunk handler. Each chunk holds signed 16-bit samples with its sample rate and channel count. Paused recordings deliver nothing.

```tsx
import { Recorder } from "nsh-microphone";

export async function countSamples(recorder: Recorder, onTotal: (total: number) => void) {
  let total = 0;
  await recorder.start({ encoder: "pcm16bits", sampleRate: 16000 }, (chunk) => {
    total += chunk.data.length;
    onTotal(total);
  });
}
```
```rust
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use nsh_microphone::{AudioChunk, Encoder, RecordConfig, Recorder, RecorderError};

pub async fn count_samples(
    recorder: &Recorder,
    total: Arc<AtomicUsize>,
) -> Result<(), RecorderError> {
    let mut config = RecordConfig::default();
    config.encoder = Encoder::Pcm16bits;
    config.sample_rate = 16_000;
    recorder
        .start(
            &config,
            Arc::new(move |chunk: AudioChunk| {
                total.fetch_add(chunk.data.len(), Ordering::Relaxed);
            }),
        )
        .await
}
```

A stopped stream has no path. Its duration is still reported.

## Level meter

The listener receives `average` and `peak` between 0 and 1 while a recording is running or paused. The shortest interval is 10 ms.

```tsx
import { Recorder } from "nsh-microphone";

export function meter(recorder: Recorder, show: (peak: number) => void) {
  return recorder.onAmplitudeChanged(100, (amplitude) => show(amplitude.peak));
}
```
```rust
use std::time::Duration;

use nsh_microphone::{Recorder, Subscription};

pub fn meter(recorder: &Recorder, show: impl Fn(f32) + 'static) -> Subscription {
    recorder.on_amplitude_changed(Duration::from_millis(100), move |amplitude| {
        show(amplitude.peak)
    })
}
```

TSX returns a function that stops the meter. Rust returns a `Subscription` that stops when dropped. The Rust meter runs on NSH's timer, so start it inside your app.
