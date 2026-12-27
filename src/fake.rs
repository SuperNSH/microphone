use std::{
    future::ready,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use tokio::sync::oneshot;

use crate::{
    backend::{Backend, BackendEvent, BackendFuture, ChunkSink, EventSink},
    error::{ErrorKind, RecorderError},
    options::{
        Amplitude, AudioChunk, Encoder, InputDevice, PermissionState, RecordConfig,
        StoppedRecording,
    },
};

#[derive(Clone)]
pub struct FakeBackend {
    state: Arc<Mutex<FakeState>>,
}

struct FakeState {
    check_answer: Result<PermissionState, RecorderError>,
    request_answer: Result<PermissionState, RecorderError>,
    devices: Result<Vec<InputDevice>, RecorderError>,
    encoder_supported: Result<bool, RecorderError>,
    next_start_error: Option<RecorderError>,
    next_pause_error: Option<RecorderError>,
    next_resume_error: Option<RecorderError>,
    next_amplitude_error: Option<RecorderError>,
    amplitude: Amplitude,
    next_stop_error: Option<RecorderError>,
    next_cancel_error: Option<RecorderError>,
    next_dispose_error: Option<RecorderError>,
    hold_armed: bool,
    held: Option<oneshot::Sender<Result<StoppedRecording, RecorderError>>>,
    recording: bool,
    paused: bool,
    sink: Option<ChunkSink>,
    events: Option<EventSink>,
    last_config: Option<RecordConfig>,
    starts: usize,
    pauses: usize,
    resumes: usize,
    stops: usize,
    cancels: usize,
    disposals: usize,
    chunks: usize,
}

impl Default for FakeBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeBackend {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeState {
                check_answer: Ok(PermissionState::Granted),
                request_answer: Ok(PermissionState::Granted),
                devices: Ok(vec![InputDevice {
                    id: "built-in-mic".to_owned(),
                    label: Some("Built-in microphone".to_owned()),
                }]),
                encoder_supported: Ok(true),
                next_start_error: None,
                next_pause_error: None,
                next_resume_error: None,
                next_amplitude_error: None,
                amplitude: Amplitude::default(),
                next_stop_error: None,
                next_cancel_error: None,
                next_dispose_error: None,
                hold_armed: false,
                held: None,
                recording: false,
                paused: false,
                sink: None,
                events: None,
                last_config: None,
                starts: 0,
                pauses: 0,
                resumes: 0,
                stops: 0,
                cancels: 0,
                disposals: 0,
                chunks: 0,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_check_permissions(&self, answer: Result<PermissionState, RecorderError>) {
        self.lock().check_answer = answer;
    }

    pub fn set_request_permissions(&self, answer: Result<PermissionState, RecorderError>) {
        self.lock().request_answer = answer;
    }

    pub fn set_devices(&self, answer: Result<Vec<InputDevice>, RecorderError>) {
        self.lock().devices = answer;
    }

    pub fn set_encoder_supported(&self, answer: Result<bool, RecorderError>) {
        self.lock().encoder_supported = answer;
    }

    pub fn fail_next_start(&self, error: RecorderError) {
        self.lock().next_start_error = Some(error);
    }

    pub fn fail_next_pause(&self, error: RecorderError) {
        self.lock().next_pause_error = Some(error);
    }

    pub fn fail_next_resume(&self, error: RecorderError) {
        self.lock().next_resume_error = Some(error);
    }

    pub fn set_amplitude(&self, amplitude: Amplitude) {
        self.lock().amplitude = amplitude;
    }

    pub fn fail_next_amplitude(&self, error: RecorderError) {
        self.lock().next_amplitude_error = Some(error);
    }

    pub fn fail_next_stop(&self, error: RecorderError) {
        self.lock().next_stop_error = Some(error);
    }

    pub fn fail_next_cancel(&self, error: RecorderError) {
        self.lock().next_cancel_error = Some(error);
    }

    pub fn fail_next_dispose(&self, error: RecorderError) {
        self.lock().next_dispose_error = Some(error);
    }

    pub fn hold_stop(&self) {
        self.lock().hold_armed = true;
    }

    pub fn finish_stop(&self, answer: Result<StoppedRecording, RecorderError>) -> bool {
        match self.lock().held.take() {
            Some(sender) => {
                let _ = sender.send(answer);
                true
            }
            None => false,
        }
    }

    pub fn push_chunk(&self, chunk: AudioChunk) -> bool {
        let sink = {
            let mut state = self.lock();
            if !state.recording || state.paused {
                return false;
            }
            state.chunks += 1;
            state.sink.clone()
        };
        match sink {
            Some(sink) => {
                sink(chunk);
                true
            }
            None => false,
        }
    }

    pub fn interrupt(&self) -> bool {
        self.emit(BackendEvent::Interrupted)
    }

    pub fn fail(&self, error: RecorderError) -> bool {
        self.emit(BackendEvent::Failed(error))
    }

    fn emit(&self, event: BackendEvent) -> bool {
        let events = {
            let mut state = self.lock();
            if !state.recording {
                return false;
            }
            state.paused = true;
            state.events.clone()
        };
        match events {
            Some(events) => {
                events(event);
                true
            }
            None => false,
        }
    }

    pub fn recording(&self) -> bool {
        self.lock().recording
    }

    pub fn last_config(&self) -> Option<RecordConfig> {
        self.lock().last_config.clone()
    }

    pub fn starts(&self) -> usize {
        self.lock().starts
    }

    pub fn pauses(&self) -> usize {
        self.lock().pauses
    }

    pub fn resumes(&self) -> usize {
        self.lock().resumes
    }

    pub fn stops(&self) -> usize {
        self.lock().stops
    }

    pub fn cancels(&self) -> usize {
        self.lock().cancels
    }

    pub fn disposals(&self) -> usize {
        self.lock().disposals
    }

    pub fn chunks(&self) -> usize {
        self.lock().chunks
    }
}

impl Backend for FakeBackend {
    fn check_permissions(&self) -> BackendFuture<'_, Result<PermissionState, RecorderError>> {
        let answer = self.lock().check_answer.clone();
        Box::pin(ready(answer))
    }

    fn request_permissions(&self) -> BackendFuture<'_, Result<PermissionState, RecorderError>> {
        let answer = self.lock().request_answer.clone();
        Box::pin(ready(answer))
    }

    fn list_input_devices(&self) -> BackendFuture<'_, Result<Vec<InputDevice>, RecorderError>> {
        let devices = self.lock().devices.clone();
        Box::pin(ready(devices))
    }

    fn is_encoder_supported(
        &self,
        _encoder: Encoder,
    ) -> BackendFuture<'_, Result<bool, RecorderError>> {
        let answer = self.lock().encoder_supported.clone();
        Box::pin(ready(answer))
    }

    fn start(&self, config: &RecordConfig, sink: ChunkSink) -> Result<(), RecorderError> {
        let mut state = self.lock();
        state.last_config = Some(config.clone());
        if let Some(error) = state.next_start_error.take() {
            return Err(error);
        }
        state.starts += 1;
        state.recording = true;
        state.paused = false;
        state.sink = Some(sink);
        Ok(())
    }

    fn open<'a>(
        &'a self,
        config: &'a RecordConfig,
        sink: ChunkSink,
        events: EventSink,
    ) -> BackendFuture<'a, Result<(), RecorderError>> {
        let answer = self.start(config, sink);
        if answer.is_ok() {
            self.lock().events = Some(events);
        }
        Box::pin(ready(answer))
    }

    fn pause(&self) -> Result<(), RecorderError> {
        let mut state = self.lock();
        if let Some(error) = state.next_pause_error.take() {
            return Err(error);
        }
        state.pauses += 1;
        state.paused = true;
        Ok(())
    }

    fn resume(&self) -> Result<(), RecorderError> {
        let mut state = self.lock();
        if let Some(error) = state.next_resume_error.take() {
            return Err(error);
        }
        state.resumes += 1;
        state.paused = false;
        Ok(())
    }

    fn amplitude(&self) -> BackendFuture<'_, Result<Amplitude, RecorderError>> {
        let answer = {
            let mut state = self.lock();
            let level = state.amplitude;
            state.next_amplitude_error.take().map_or(Ok(level), Err)
        };
        Box::pin(ready(answer))
    }

    fn stop(&self) -> BackendFuture<'_, Result<StoppedRecording, RecorderError>> {
        let mut state = self.lock();
        state.stops += 1;
        state.recording = false;
        state.paused = false;
        state.sink = None;
        if let Some(error) = state.next_stop_error.take() {
            return Box::pin(ready(Err(error)));
        }
        if state.hold_armed {
            state.hold_armed = false;
            let (sender, receiver) = oneshot::channel();
            state.held = Some(sender);
            return Box::pin(async move {
                receiver
                    .await
                    .unwrap_or_else(|_| Err(RecorderError::new(ErrorKind::Cancelled)))
            });
        }
        Box::pin(ready(Ok(StoppedRecording {
            path: Some("recording.m4a".to_owned()),
            duration_ms: Some(0),
        })))
    }

    fn cancel(&self) -> BackendFuture<'_, Result<(), RecorderError>> {
        let answer = {
            let mut state = self.lock();
            state.cancels += 1;
            state.recording = false;
            state.paused = false;
            state.sink = None;
            state.next_cancel_error.take().map_or(Ok(()), Err)
        };
        Box::pin(ready(answer))
    }

    fn dispose(&self) -> BackendFuture<'_, Result<(), RecorderError>> {
        let answer = {
            let mut state = self.lock();
            state.disposals += 1;
            state.recording = false;
            state.paused = false;
            state.sink = None;
            state.next_dispose_error.take().map_or(Ok(()), Err)
        };
        Box::pin(ready(answer))
    }
}
