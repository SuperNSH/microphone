use std::sync::Arc;

use nsh_microphone::{AudioChunk, Encoder, Output, RecordConfig, Recorder, RecorderError};

pub async fn start_note(recorder: &Recorder, path: String) -> Result<(), RecorderError> {
    let mut config = RecordConfig::default();
    config.encoder = Encoder::Wav;
    config.output = Output::File { path };
    recorder.start(&config, Arc::new(|_: AudioChunk| {})).await
}

pub async fn finish_note(recorder: &Recorder) -> Result<Option<u64>, RecorderError> {
    let stopped = recorder.stop().await?;
    Ok(stopped.duration_ms)
}
