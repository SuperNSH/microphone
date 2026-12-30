# Decisions

Each entry says what was chosen and why. `docs/parity.md` lists what each API does on each platform.

## Decided

### NSH 0.11.1

The build targets NSH 0.11.1, the release CI installs (`NSH_VERSION: v0.11.1`). It moved from 0.7.1 to 0.8.0 on 2026-12-04, to 0.8.1 with the root-layout move, to 0.9.0 on 2026-12-09, to 0.10.0 on 2026-12-18, to 0.10.1 on 2026-12-18, and to 0.11.1 on 2026-12-27. The nsh-core, nsh-engine and nsh-testing versions were verified on crates.io. API names are read from the published `v0.10.1` sources; NSH's HEAD is never used as an API reference.

### cpal on Windows and Linux, the AVAudioEngine tap on every Apple target

The brief's recommended path was "cpal on desktop". Windows and Linux take it (cpal 0.18.2, the WASAPI and ALSA hosts). macOS deviates from that line: it shares the Apple layer with iOS — objc2 0.6, block2 0.6 and objc2-avf-audio 0.3.2's AVAudioEngine input tap — instead of cpal. objc2-avf-audio is declared with `default-features = false` and an explicit feature list — std, alloc, AVAudioApplication, AVAudioBuffer, AVAudioEngine, AVAudioFile, AVAudioFormat, AVAudioIONode, AVAudioMixing, AVAudioNode, AVAudioSession, AVAudioSessionRoute, AVAudioSessionTypes, AVAudioSettings, AVAudioTypes, AVAudioTime — as `Cargo.toml` records. AVAudioSessionTypes was added beyond the contract's original list, in a core fix round, because the Apple layer's session and route-change handling needs the types it exposes. The brief's own edge cases demand session handling cpal does not have: a route change must rebuild the audio graph, and a call interruption must stop the tap until an explicit restart, both AVAudioSession notifications. One Apple layer serves iOS and macOS, so the handling is written once. Android records through AudioRecord over JNI (jni 0.22.4 and ndk-context 0.1.1).

### Platforms in scope

iOS, macOS, Windows, Linux and the web are real implementations. The web backend lives in `src/platform/web.rs`, selected on wasm32: Web Audio `AudioWorklet` produces PCM for streams and WAV or pcm16bits files, and `MediaRecorder` records the compressed encoders the browser reports as supported. CI compiles and lints every platform layer; its device jobs run the real backends on virtual audio devices, Android emulators, the iOS simulator and headless Chrome with a fake microphone. Real hardware, real permission prompts, Firefox and Safari are not run in CI.

### The web backend stays in Rust, with no TSX backend or npm package

NSH's web runtime runs TSX on the browser's JavaScript engine and Rust in WebAssembly, with native modules bridged to wasm exports, so `rustBackend()` reaches `src/platform/web.rs` without a separate TSX web backend. Browser APIs come from the existing wasm32 dependencies `web-sys`, `js-sys`, `wasm-bindgen` and `wasm-bindgen-futures`; nothing is added to the npm surface. File output cannot write the requested path in a browser, so `stop` ignores `output.path` and returns a `blob:` URL that the app owns and revokes; the crate does not revoke it, so an earlier take stays readable. `background` is accepted and ignored because browsers have no matching background-capture mode. `open` creates the `AudioContext` and starts `MediaRecorder` after awaiting `getUserMedia`, so Safari/iOS user-gesture timing remains unverified.

### Stable error codes

Eight error kinds, each with a stable `ERR_MICROPHONE_*` code and one message, worded identically in the Rust crate and the TypeScript package, so an app matches on the code in either language. A platform's own status number travels with the error where the platform gives one: AVAudioSession error codes and osstatus on Apple, the JNI exception's detail on Android, cpal's error text on the desktop hosts.

### Stream chunks go through a sink, and pause drops them

Stream output is delivered as `AudioChunk`s through the `ChunkSink` handed to `start` (`onChunk` in TypeScript). A paused recording drops chunks instead of queuing them, so a resumed recording continues from live audio and memory stays flat over a long pause.

### The native TSX surface streams through a callback

NSH 0.6.0 lets a crate keep a TSX function as a `Callback<T>` and call it from another thread with `post` (the platform sink sends each chunk over a channel, and a task started with `CallCx::start` posts it on the engine thread); the `Stop` a listening call returns ends it. `NativeRecorder.onChunk` is built on that: `rustBackend` sets it before a stream `start` and ends it after `stop`, `cancel` and `dispose`. The samples cross as a number array, copied into an `Int16Array`; a `Vec<u8>` would be smaller, but this is the form that needs no byte packing. The same mechanism would carry `onError`; that stays open because the platform layers have no error channel (`docs/parity.md`). What no CI run shows is audio on a device.

The first version of this surface refused a stream output with `ERR_MICROPHONE_INVALID_ARGUMENT`, because the build then targeted NSH 0.4.0 and no chunk callback had been verified.

### Amplitude and state events: the crate polls, the platform does not push

`onStateChanged` is a listener list on the recorder's gate, fired after each change outside the lock. `onAmplitudeChanged` reads `amplitude()` on a timer: no platform layer meters on its own schedule, so a push would only move the timer into each layer. A Rust call needs an NSH owner (it spawns a task), and the TSX one uses `setInterval`.

### One demo, two test apps

`examples/demo` is the user-facing app: it records a WAV file, shows the level meter, and is packaged for the nine CI targets, published as the `latest` release, and deployed to Pages. `examples/tsx-app` holds the `nsh test` suite on the memory backend, and `examples/rust-app` holds the Rust example and its `Headless` test. The old `site/` status page is gone; Pages now serves the web demo.

### Gates: run in CI only

AGENTS.md forbids building or testing on a developer machine, so every gate runs in `.github/workflows/ci.yml`. Run https://github.com/SuperNSH/microphone/actions/runs/44381766793 passed the format, Rust, cross-check and TypeScript gates before the layout move. The standardized workflow adds the package check, the Rust example, demo packaging and Pages. The Linux jobs install `libasound2-dev` and `pkg-config` because `nsh` compiles the crate on Linux and links ALSA.

### The five references (STEP 0)

All five reference clones resolved to their canonical repositories, and none failed: [record](https://github.com/llfbandit/record), [react-native-audio-api](https://github.com/software-mansion/react-native-audio-api), [cpal](https://github.com/RustAudio/cpal), [nsh](https://github.com/longbridge/nsh) and [biometrics](https://github.com/SuperNSH/biometrics). The run verified all five, and the `v0.4.0` tag in `.refs/nsh`, before any area started.
