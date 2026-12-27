use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use nsh_core::prelude::*;
use tokio::sync::{mpsc, oneshot};

use crate::{
    backend::ChunkSink,
    error::{ErrorKind, RecorderError},
    options::{AudioChunk, Encoder, Output, RecordConfig},
    recorder::Recorder,
};

#[derive(JsObject, Clone, Debug, Default)]
pub struct NativeRecordConfig {
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    pub bit_rate: Option<u32>,
    pub encoder: Option<String>,
    pub path: Option<String>,
    pub device_id: Option<String>,
    pub background: Option<bool>,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeRecorderEvent {
    pub kind: String,
    pub code: Option<String>,
    pub message: Option<String>,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeInputDevice {
    pub id: String,
    pub label: Option<String>,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeAmplitude {
    pub average: f32,
    pub peak: f32,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeAudioChunk {
    pub data: Vec<i16>,
    pub sample_rate: u32,
    pub channels: u16,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeStoppedRecording {
    pub path: Option<String>,
    pub duration_ms: Option<u64>,
}

enum Forward {
    Chunk(AudioChunk),
    Flush(oneshot::Sender<()>),
}

type ChunkSlot = Arc<Mutex<Option<mpsc::UnboundedSender<Forward>>>>;

#[class]
pub struct NativeRecorder {
    recorder: Recorder,
    chunks: ChunkSlot,
}

#[class]
impl NativeRecorder {
    pub fn new() -> NativeRecorder {
        NativeRecorder {
            recorder: Recorder::new(),
            chunks: ChunkSlot::default(),
        }
    }

    pub async fn check_permissions(this: Instance<Self>) -> Result<String, JsError> {
        let recorder = this.with(|native| native.recorder.clone());
        let permission = recorder.check_permissions().await.map_err(into_js)?;
        Ok(permission.name().to_owned())
    }

    pub async fn request_permissions(this: Instance<Self>) -> Result<String, JsError> {
        let recorder = this.with(|native| native.recorder.clone());
        let permission = recorder.request_permissions().await.map_err(into_js)?;
        Ok(permission.name().to_owned())
    }

    pub async fn list_input_devices(
        this: Instance<Self>,
    ) -> Result<Vec<NativeInputDevice>, JsError> {
        let recorder = this.with(|native| native.recorder.clone());
        let devices = recorder.list_input_devices().await.map_err(into_js)?;
        Ok(devices
            .into_iter()
            .map(|device| NativeInputDevice {
                id: device.id,
                label: device.label,
            })
            .collect())
    }

    pub async fn is_encoder_supported(
        this: Instance<Self>,
        encoder: String,
    ) -> Result<bool, JsError> {
        let recorder = this.with(|native| native.recorder.clone());
        let encoder = encoder_from_name(&encoder).ok_or_else(|| {
            invalid("encoder must be one of the AudioEncoder names, such as \"aacLc\"")
        })?;
        recorder
            .is_encoder_supported(encoder)
            .await
            .map_err(into_js)
    }

    pub async fn supports(
        this: Instance<Self>,
        config: Option<NativeRecordConfig>,
    ) -> Result<bool, JsError> {
        let recorder = this.with(|native| native.recorder.clone());
        let config = to_record_config(config.unwrap_or_default())?;
        recorder.supports(&config).await.map_err(into_js)
    }

    pub async fn start(
        this: Instance<Self>,
        config: Option<NativeRecordConfig>,
    ) -> Result<(), JsError> {
        let (recorder, chunks) =
            this.with(|native| (native.recorder.clone(), native.chunks.clone()));
        let config = to_record_config(config.unwrap_or_default())?;
        recorder
            .start(&config, chunk_sink(chunks))
            .await
            .map_err(into_js)
    }

    pub fn on_chunk(
        &self,
        #[args(chunk)] listener: Callback<NativeAudioChunk>,
        cx: CallCx<'_>,
    ) -> Stop {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let mine = sender.clone();
        *lock(&self.chunks) = Some(sender);
        cx.start(async move {
            forward(&mut receiver, |chunk| {
                listener.post(to_native_chunk(chunk));
            })
            .await;
        });
        let chunks = Arc::clone(&self.chunks);
        Stop::new(move || clear_chunks(&chunks, &mine))
    }

    pub fn on_event(
        &self,
        #[args(event)] listener: Callback<NativeRecorderEvent>,
        cx: CallCx<'_>,
    ) -> Stop {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let interruptions = sender.clone();
        let interrupted = self.recorder.on_interrupted(move || {
            let _ = interruptions.send(interrupted_event());
        });
        let failed = self.recorder.on_error(move |error| {
            let _ = sender.send(failed_event(&error));
        });
        cx.start(async move {
            while let Some(event) = receiver.recv().await {
                listener.post(event);
            }
        });
        Stop::new(move || drop((interrupted, failed)))
    }

    pub fn pause(&self) -> Result<(), JsError> {
        self.recorder.pause().map_err(into_js)
    }

    pub fn resume(&self) -> Result<(), JsError> {
        self.recorder.resume().map_err(into_js)
    }

    pub async fn amplitude(this: Instance<Self>) -> Result<NativeAmplitude, JsError> {
        let recorder = this.with(|native| native.recorder.clone());
        let amplitude = recorder.amplitude().await.map_err(into_js)?;
        Ok(NativeAmplitude {
            average: amplitude.average,
            peak: amplitude.peak,
        })
    }

    pub async fn stop(this: Instance<Self>) -> Result<NativeStoppedRecording, JsError> {
        let (recorder, chunks) =
            this.with(|native| (native.recorder.clone(), native.chunks.clone()));
        let stopped = recorder.stop().await.map_err(into_js)?;
        flush(&chunks).await;
        Ok(NativeStoppedRecording {
            path: stopped.path,
            duration_ms: stopped.duration_ms,
        })
    }

    pub async fn cancel(this: Instance<Self>) -> Result<(), JsError> {
        let recorder = this.with(|native| native.recorder.clone());
        recorder.cancel().await.map_err(into_js)
    }

    pub async fn release(this: Instance<Self>) -> Result<(), JsError> {
        let recorder = this.with(|native| native.recorder.clone());
        recorder.dispose().await.map_err(into_js)
    }
}

impl Default for NativeRecorder {
    fn default() -> Self {
        Self::new()
    }
}

fn interrupted_event() -> NativeRecorderEvent {
    NativeRecorderEvent {
        kind: "interrupted".to_owned(),
        code: None,
        message: None,
    }
}

fn failed_event(error: &RecorderError) -> NativeRecorderEvent {
    NativeRecorderEvent {
        kind: "failed".to_owned(),
        code: Some(error.code().to_owned()),
        message: Some(error.message().to_owned()),
    }
}

async fn forward(
    receiver: &mut mpsc::UnboundedReceiver<Forward>,
    mut post: impl FnMut(AudioChunk),
) {
    while let Some(next) = receiver.recv().await {
        match next {
            Forward::Chunk(chunk) => post(chunk),
            Forward::Flush(done) => {
                let _ = done.send(());
            }
        }
    }
}

async fn flush(chunks: &ChunkSlot) {
    let (done, posted) = oneshot::channel();
    let asked = lock(chunks)
        .as_ref()
        .is_some_and(|sender| sender.send(Forward::Flush(done)).is_ok());
    if asked {
        let _ = posted.await;
    }
}

fn lock(chunks: &ChunkSlot) -> MutexGuard<'_, Option<mpsc::UnboundedSender<Forward>>> {
    chunks.lock().unwrap_or_else(PoisonError::into_inner)
}

fn chunk_sink(chunks: ChunkSlot) -> ChunkSink {
    Arc::new(move |chunk| {
        if let Some(sender) = lock(&chunks).as_ref() {
            let _ = sender.send(Forward::Chunk(chunk));
        }
    })
}

fn clear_chunks(chunks: &ChunkSlot, mine: &mpsc::UnboundedSender<Forward>) {
    let mut slot = lock(chunks);
    if slot
        .as_ref()
        .is_some_and(|current| current.same_channel(mine))
    {
        *slot = None;
    }
}

fn to_native_chunk(chunk: AudioChunk) -> NativeAudioChunk {
    NativeAudioChunk {
        data: chunk.data,
        sample_rate: chunk.sample_rate,
        channels: chunk.channels,
    }
}

fn into_js(error: RecorderError) -> JsError {
    JsError::Error(error.message().to_owned()).with_code(error.code())
}

fn invalid(message: &str) -> JsError {
    JsError::Error(message.to_owned()).with_code(ErrorKind::InvalidArgument.code())
}

const ENCODERS: [Encoder; 10] = [
    Encoder::AacLc,
    Encoder::AacEld,
    Encoder::AacHe,
    Encoder::AmrNb,
    Encoder::AmrWb,
    Encoder::Flac,
    Encoder::Opus,
    Encoder::Pcm16bits,
    Encoder::Vorbis,
    Encoder::Wav,
];

fn encoder_from_name(name: &str) -> Option<Encoder> {
    ENCODERS.into_iter().find(|encoder| encoder.name() == name)
}

fn to_record_config(config: NativeRecordConfig) -> Result<RecordConfig, JsError> {
    let defaults = RecordConfig::default();
    let encoder = match config.encoder.as_deref() {
        None => defaults.encoder,
        Some(name) => encoder_from_name(name).ok_or_else(|| {
            invalid("encoder must be one of the AudioEncoder names, such as \"aacLc\"")
        })?,
    };
    Ok(RecordConfig {
        sample_rate: config.sample_rate.unwrap_or(defaults.sample_rate),
        channels: config.channels.unwrap_or(defaults.channels),
        bit_rate: config.bit_rate.unwrap_or(defaults.bit_rate),
        encoder,
        output: config
            .path
            .map_or(Output::Stream, |path| Output::File { path }),
        device_id: config.device_id,
        background: config.background.unwrap_or(defaults.background),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_encoder_has_the_name_tsx_uses() {
        for encoder in ENCODERS {
            assert_eq!(encoder_from_name(encoder.name()), Some(encoder));
        }
        assert_eq!(encoder_from_name("aacLC"), None);
    }

    #[test]
    fn an_unknown_encoder_name_is_refused_and_a_known_one_is_kept() {
        let refused = to_record_config(NativeRecordConfig {
            encoder: Some("mp3".to_owned()),
            path: Some("recording.m4a".to_owned()),
            ..NativeRecordConfig::default()
        })
        .err();
        assert_eq!(
            refused.as_ref().and_then(|error| error.code()),
            Some("ERR_MICROPHONE_INVALID_ARGUMENT")
        );

        let kept = to_record_config(NativeRecordConfig {
            encoder: Some("opus".to_owned()),
            path: Some("recording.m4a".to_owned()),
            ..NativeRecordConfig::default()
        })
        .ok();
        assert_eq!(kept.map(|config| config.encoder), Some(Encoder::Opus));
    }

    #[test]
    fn a_config_without_a_path_streams() {
        let config = to_record_config(NativeRecordConfig::default()).ok();
        assert_eq!(config, Some(RecordConfig::default()));
        assert_eq!(config.map(|config| config.output), Some(Output::Stream));
    }

    fn received(receiver: &mut mpsc::UnboundedReceiver<Forward>) -> Option<AudioChunk> {
        match receiver.try_recv() {
            Ok(Forward::Chunk(chunk)) => Some(chunk),
            _ => None,
        }
    }

    fn chunk(first: i16) -> AudioChunk {
        AudioChunk {
            data: vec![first, first + 1],
            sample_rate: 16_000,
            channels: 1,
        }
    }

    #[test]
    fn the_sink_hands_chunks_to_the_listener_in_order_and_drops_them_without_one() {
        let chunks = ChunkSlot::default();
        let sink = chunk_sink(Arc::clone(&chunks));
        sink(chunk(0));

        let (sender, mut receiver) = mpsc::unbounded_channel();
        *lock(&chunks) = Some(sender);
        sink(chunk(1));
        sink(chunk(3));
        assert_eq!(received(&mut receiver), Some(chunk(1)));
        assert_eq!(received(&mut receiver), Some(chunk(3)));
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn ending_a_listener_does_not_end_the_one_that_replaced_it() {
        let chunks = ChunkSlot::default();
        let (first, _first_receiver) = mpsc::unbounded_channel();
        let first_mine = first.clone();
        *lock(&chunks) = Some(first);
        let (second, mut second_receiver) = mpsc::unbounded_channel();
        let second_mine = second.clone();
        *lock(&chunks) = Some(second);

        clear_chunks(&chunks, &first_mine);
        chunk_sink(Arc::clone(&chunks))(chunk(5));
        assert_eq!(received(&mut second_receiver), Some(chunk(5)));

        clear_chunks(&chunks, &second_mine);
        assert!(lock(&chunks).is_none());
    }

    #[tokio::test]
    async fn a_flush_is_answered_after_the_chunks_sent_before_it() {
        let chunks = ChunkSlot::default();
        flush(&chunks).await;

        let (sender, mut receiver) = mpsc::unbounded_channel();
        *lock(&chunks) = Some(sender);
        let sink = chunk_sink(Arc::clone(&chunks));
        sink(chunk(1));
        sink(chunk(3));
        let posted = Mutex::new(Vec::new());
        tokio::select! {
            () = forward(&mut receiver, |chunk| posted.lock().unwrap().push(chunk)) => {}
            () = flush(&chunks) => {}
        }
        assert_eq!(*posted.lock().unwrap(), vec![chunk(1), chunk(3)]);
    }

    #[test]
    fn device_and_background_options_reach_the_recorder() {
        let config = to_record_config(NativeRecordConfig {
            device_id: Some("usb".to_owned()),
            background: Some(true),
            ..NativeRecordConfig::default()
        })
        .ok();
        assert_eq!(
            config.map(|config| (config.device_id, config.background)),
            Some((Some("usb".to_owned()), true))
        );
    }

    #[test]
    fn events_name_what_happened() {
        assert_eq!(interrupted_event().kind, "interrupted");
        let failed = failed_event(&RecorderError::new(ErrorKind::NotAvailable));
        assert_eq!(failed.kind, "failed");
        assert_eq!(failed.code.as_deref(), Some("ERR_MICROPHONE_NOT_AVAILABLE"));
    }

    #[test]
    fn a_chunk_keeps_its_samples_rate_and_channels() {
        let native = to_native_chunk(chunk(7));
        assert_eq!(native.data, vec![7, 8]);
        assert_eq!(native.sample_rate, 16_000);
        assert_eq!(native.channels, 1);
    }

    #[test]
    fn unset_options_keep_the_defaults() {
        let config = to_record_config(NativeRecordConfig {
            path: Some("recording.m4a".to_owned()),
            ..NativeRecordConfig::default()
        })
        .ok();
        assert_eq!(
            config,
            Some(RecordConfig {
                output: Output::File {
                    path: "recording.m4a".to_owned()
                },
                ..RecordConfig::default()
            })
        );
    }
}
