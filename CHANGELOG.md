# Changelog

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
