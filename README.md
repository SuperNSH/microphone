# nsh-microphone

Record audio to a file or an in-memory stream from [Native Shell](https://nsh.dev) apps, in Rust and in TSX. Built for voice notes and live level meters, not speech-to-text. The API follows Flutter's [`record`](https://pub.dev/packages/record) and [react-native-audio-api](https://github.com/software-mansion/react-native-audio-api) where they overlap; `docs/parity.md` lists every difference.

What it does:

- Records through cpal on Windows and Linux, an AVAudioEngine input tap on iOS and macOS, and `AudioRecord` over JNI on Android.
- Writes a WAV file or delivers 16-bit PCM chunks through a callback while recording.
- Checks and requests microphone permission, lists input devices, and reports live amplitude.
- Pauses, resumes, stops and cancels through one state machine, with a stable `ERR_MICROPHONE_*` code for every failure.
- Exposes a native module as `#[native_module("nsh-microphone/native")]` with `NativeRecorder`, and `rustBackend()` and `memoryBackend()` in TSX.

`docs/parity.md` lists every reference API and what it does here. `docs/decisions.md` says why each choice was made.

## Install

In the app's directory:

```sh
nsh add nsh-microphone
```

Needs NSH 0.11.0 or later. In a Rust app, `cargo add nsh-microphone` pulls in nsh-core 0.11.0.

The TSX imports are `nsh-microphone`, `nsh-microphone/rust` and `nsh-microphone/memory`.

## Try the demo

`examples/demo` records a WAV file, shows the level meter and lets you stop or cancel. Open it on the web at https://supernsh.github.io/microphone/ (the web target reports `ERR_MICROPHONE_NOT_AVAILABLE`), or download a build of the latest `master`:

| Platform | Download |
|---|---|
| macOS (Apple silicon) | [microphone-demo-macos-arm64.zip](https://github.com/SuperNSH/microphone/releases/latest/download/microphone-demo-macos-arm64.zip) |
| macOS (Intel) | [microphone-demo-macos-x86_64.zip](https://github.com/SuperNSH/microphone/releases/latest/download/microphone-demo-macos-x86_64.zip) |
| Linux x86_64 | [microphone-demo-linux-x86_64.tar.gz](https://github.com/SuperNSH/microphone/releases/latest/download/microphone-demo-linux-x86_64.tar.gz) |
| Linux arm64 | [microphone-demo-linux-arm64.tar.gz](https://github.com/SuperNSH/microphone/releases/latest/download/microphone-demo-linux-arm64.tar.gz) |
| Windows x86_64 | [microphone-demo-windows-x86_64.zip](https://github.com/SuperNSH/microphone/releases/latest/download/microphone-demo-windows-x86_64.zip) |
| Windows arm64 | [microphone-demo-windows-arm64.zip](https://github.com/SuperNSH/microphone/releases/latest/download/microphone-demo-windows-arm64.zip) |
| iOS simulator | [microphone-demo-ios-simulator.zip](https://github.com/SuperNSH/microphone/releases/latest/download/microphone-demo-ios-simulator.zip) |
| Android (arm64) | [microphone-demo-android.apk](https://github.com/SuperNSH/microphone/releases/latest/download/microphone-demo-android.apk) |
| Web (static site) | [microphone-demo-web.tar.gz](https://github.com/SuperNSH/microphone/releases/latest/download/microphone-demo-web.tar.gz) |

- **macOS:** the app is signed ad hoc, not notarized. Clear the browser quarantine before opening it: `xattr -dr com.apple.quarantine <the unzipped .app>`.
- **iOS simulator:** an arm64 simulator build, so it needs Xcode with an iOS simulator runtime on an Apple silicon Mac. Unzip and install it on a booted simulator with `xcrun simctl install booted <the unzipped .app>`, or drag the `.app` onto the simulator window.

The first recording asks for microphone access. iOS and macOS get `NSMicrophoneUsageDescription` and the audio-input entitlement from the crate's `package.metadata.nsh`; Android gets `android.permission.RECORD_AUDIO`.

## Install and use it in Rust

Add the crate to `Cargo.toml`:

```toml
[dependencies]
nsh-microphone = "0.4"
```

```rust
use std::sync::Arc;

use nsh_microphone::{Encoder, Output, RecordConfig, Recorder, RecorderError};

async fn record_note(recorder: &Recorder) -> Result<Option<String>, RecorderError> {
    let mut config = RecordConfig::default();
    config.encoder = Encoder::Wav;
    config.output = Output::File { path: "note.wav".to_owned() };
    recorder.start(&config, Arc::new(|_chunk| {})).await?;
    let stopped = recorder.stop().await?;
    Ok(stopped.path)
}
```

`Recorder::new()` uses the platform backend. `Recorder::with_backend` takes a custom `Backend`; `FakeBackend` is the one tests use.

## Install and use it in TSX

After `nsh add nsh-microphone`, import as below. From a local checkout instead, add a path dependency in the app's `nsh.json`:

```json
{
  "name": "My app",
  "id": "com.example.app",
  "version": "0.1.0",
  "build": 1,
  "entry": "App.tsx",
  "dependencies": {
    "nsh-microphone": { "path": "path/to/microphone" }
  }
}
```

```tsx
import { asRecorderError, Recorder } from "nsh-microphone";
import { memoryBackend } from "nsh-microphone/memory";

const recorder = new Recorder({ backend: memoryBackend() });
await recorder.start({
  encoder: "wav",
  output: { kind: "file", path: "note.wav" },
});
const { path } = await recorder.stop();
```

`memoryBackend()` is the in-memory backend for tests and previews. `rustBackend()`, the default, records through the native module.

`examples/demo` is a complete app that records a WAV file through `rustBackend()`. `examples/tsx-app` holds the example and `nsh test` suite, and `examples/rust-app` holds the Rust example and headless test.

## Platform support

| Platform | Backend | Recording |
|---|---|---|
| iOS | AVAudioEngine input tap | Yes |
| macOS | AVAudioEngine input tap | Yes |
| Windows | cpal (WASAPI) | Yes |
| Linux | cpal (ALSA) | Yes |
| Android | `AudioRecord` over JNI | Yes |
| Web | none | `ERR_MICROPHONE_NOT_AVAILABLE` |

The platform layers are compiled and linted in CI but not run against hardware there; see `docs/parity.md` for what is verified and what is not.

## Layout

- `src/`: the Rust crate and native module — API in `lib.rs`, options, errors, backend seam, recorder, fake backend, native module, and platform bridges under `src/platform/`.
- `tsx/`: the TypeScript module (`index.ts`, `recorder.ts`, `errors.ts`, `options.ts`, `backend.ts`, `availability.ts`, `memory.ts`, `rust.ts`).
- `tests/`: Rust integration tests.
- `examples/demo/`: NSH demo app packaged for all nine targets.
- `examples/tsx-app/`: TSX example and pure `nsh test` suite.
- `examples/rust-app/`: Rust example and `nsh_testing::Headless` test.
- `docs/`: `brief.md`, `goals.md`, `decisions.md`, `parity.md`.

## What CI does, and what it does not

CI runs on every push to `master` and on pull requests:

- **Format**: `cargo fmt --all -- --check` for the root crate and `examples/rust-app`.
- **Rust** on Linux, macOS and Windows: Clippy with `-D warnings` over all targets and the test suite for `nsh-microphone` and `examples/rust-app`.
- **Package**: `scripts/publish-crates.sh verify` and `scripts/check-nsh-add.sh`, which installs the packaged `.crate` into a fresh TSX app with `nsh add --path` and checks all three exports.
- **Cross-check** for Android and wasm: Clippy for each target, which compiles each platform's code. Clippy for iOS and the iOS simulator runs in the macOS Rust job.
- **TypeScript**: `nsh check`, `nsh build` with no warnings, and `nsh test` in `examples/tsx-app`, plus `nsh check` in `examples/demo`.
- **Demo**, on `master` only (or manual dispatch with `demo: true`): NSH 0.11.0 is installed with its official installer, `examples/demo` is packaged for macOS, Linux and Windows (x86_64 and arm64), the iOS simulator, Android and web, and the `latest` release is replaced with those nine builds.
- **Pages**, on `master` only: the demo's web build is deployed to GitHub Pages at https://supernsh.github.io/microphone/.

No bridge has run on a real device, browser or desktop session in CI: runtime behavior of the platform bridges stays unverified on real hardware. `docs/parity.md` tracks the evidence.

## Development

Nothing builds on a developer's machine. Compile, test and package in CI, and read the results with `gh run`. `cargo fmt` is the only local command the repo expects.

## License

MIT, as in [LICENSE](LICENSE).
