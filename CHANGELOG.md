# Changelog

## [Unreleased]

- Move the crate to the repository root and the TypeScript module to `tsx/`, with `examples/demo`, `examples/tsx-app` and `examples/rust-app`.
- Declare `NSMicrophoneUsageDescription`, the macOS audio-input entitlement and `android.permission.RECORD_AUDIO` in `package.metadata.nsh`.
- Build and test the Rust example, package the demo for all nine targets, and publish the latest demo release and Pages site from CI.
- Require NSH 0.9.

## [0.1.0] - 2026-11-24

- First release on crates.io.
