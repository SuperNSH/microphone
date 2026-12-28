mod availability;
mod backend;
mod error;
mod fake;
mod native;
mod options;
mod pipeline;
mod platform;
mod recorder;
#[cfg(any(
    target_vendor = "apple",
    target_os = "android",
    target_os = "linux",
    target_os = "windows"
))]
mod session;
#[cfg(any(
    target_vendor = "apple",
    target_os = "android",
    target_os = "linux",
    target_os = "windows"
))]
mod take;
#[cfg(any(
    target_vendor = "apple",
    target_os = "android",
    target_os = "linux",
    target_os = "windows"
))]
mod watch;
mod wav;

use nsh_core::prelude::*;

pub use availability::{
    Availability, AvailabilityState, MicrophoneAvailability, use_microphone_availability,
    use_microphone_availability_for,
};
pub use backend::{Backend, BackendEvent, BackendFuture, ChunkSink, EventSink};
pub use error::{ErrorKind, RecorderError};
pub use fake::FakeBackend;
pub use native::NativeRecorder;
pub use options::{
    Amplitude, AudioChunk, Encoder, InputDevice, Output, PermissionState, RecordConfig,
    StoppedRecording,
};
pub use recorder::{Recorder, RecordingState, Subscription};

#[native_module("nsh-microphone/native")]
fn native(registry: &mut Registry) {
    registry.class::<NativeRecorder>();
}
