use std::{
    future::{Future, ready},
    pin::Pin,
    sync::Arc,
};

use crate::{
    error::RecorderError,
    options::{
        Amplitude, AudioChunk, Encoder, InputDevice, PermissionState, RecordConfig,
        StoppedRecording,
    },
};

pub type BackendFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

pub type ChunkSink = Arc<dyn Fn(AudioChunk) + Send + Sync>;

#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendEvent {
    Interrupted,
    Failed(RecorderError),
}

pub type EventSink = Arc<dyn Fn(BackendEvent) + Send + Sync>;

pub trait Backend: Send + Sync {
    fn check_permissions(&self) -> BackendFuture<'_, Result<PermissionState, RecorderError>>;

    fn request_permissions(&self) -> BackendFuture<'_, Result<PermissionState, RecorderError>>;

    fn list_input_devices(&self) -> BackendFuture<'_, Result<Vec<InputDevice>, RecorderError>>;

    fn is_encoder_supported(
        &self,
        encoder: Encoder,
    ) -> BackendFuture<'_, Result<bool, RecorderError>>;

    fn start(&self, config: &RecordConfig, sink: ChunkSink) -> Result<(), RecorderError>;

    fn supports<'a>(
        &'a self,
        config: &'a RecordConfig,
    ) -> BackendFuture<'a, Result<bool, RecorderError>> {
        self.is_encoder_supported(config.encoder)
    }

    fn open<'a>(
        &'a self,
        config: &'a RecordConfig,
        sink: ChunkSink,
        events: EventSink,
    ) -> BackendFuture<'a, Result<(), RecorderError>> {
        drop(events);
        Box::pin(ready(self.start(config, sink)))
    }

    fn pause(&self) -> Result<(), RecorderError>;

    fn resume(&self) -> Result<(), RecorderError>;

    fn amplitude(&self) -> BackendFuture<'_, Result<Amplitude, RecorderError>>;

    fn stop(&self) -> BackendFuture<'_, Result<StoppedRecording, RecorderError>>;

    fn cancel(&self) -> BackendFuture<'_, Result<(), RecorderError>>;

    fn dispose(&self) -> BackendFuture<'_, Result<(), RecorderError>>;
}
