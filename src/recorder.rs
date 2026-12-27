use std::{
    borrow::Cow,
    future::{Future, ready},
    path::Path,
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use nsh_core::prelude::{spawn, timer};
use tokio::sync::oneshot;

use crate::{
    backend::{Backend, BackendEvent, BackendFuture, ChunkSink, EventSink},
    error::{ErrorKind, RecorderError},
    options::{
        Amplitude, Encoder, InputDevice, Output, PermissionState, RecordConfig, StoppedRecording,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecordingState {
    #[default]
    Idle,
    Recording,
    Paused,
}

type StateListener = Arc<dyn Fn(RecordingState) + Send + Sync>;

type ErrorListener = Arc<dyn Fn(RecorderError) + Send + Sync>;

struct Active {
    generation: u64,
    owner: u64,
    paused: bool,
    interrupted: bool,
    stopping: bool,
}

#[derive(Default)]
struct Gate {
    next_id: u64,
    recording: Option<Active>,
    stop_waiting: Option<oneshot::Sender<RecorderError>>,
    next_listener: u64,
    listeners: Vec<(u64, StateListener)>,
    error_listeners: Vec<(u64, ErrorListener)>,
    announced: RecordingState,
}

impl Gate {
    fn state(&self) -> RecordingState {
        match self.recording.as_ref() {
            None => RecordingState::Idle,
            Some(active) if active.paused => RecordingState::Paused,
            Some(_) => RecordingState::Recording,
        }
    }
}

struct Shared {
    backend: Arc<dyn Backend>,
    owns_backend: bool,
    handles: AtomicU64,
    gate: Mutex<Gate>,
}

struct Handle {
    id: u64,
    disposed: AtomicBool,
}

impl Shared {
    fn gate(&self) -> MutexGuard<'_, Gate> {
        self.gate.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn owns(&self, generation: u64) -> bool {
        matches!(&self.gate().recording, Some(active) if active.generation == generation)
    }

    fn release(&self, generation: u64) {
        {
            let mut gate = self.gate();
            if matches!(&gate.recording, Some(active) if active.generation == generation) {
                gate.recording = None;
            }
        }
        self.announce();
    }

    fn announce(&self) {
        let (state, listeners) = {
            let mut gate = self.gate();
            let state = gate.state();
            if state == gate.announced {
                return;
            }
            gate.announced = state;
            let listeners: Vec<StateListener> = gate
                .listeners
                .iter()
                .map(|(_, listener)| Arc::clone(listener))
                .collect();
            (state, listeners)
        };
        for listener in listeners {
            listener(state);
        }
    }

    fn handle(&self) -> Arc<Handle> {
        Arc::new(Handle {
            id: self.handles.fetch_add(1, Ordering::Relaxed),
            disposed: AtomicBool::new(false),
        })
    }

    fn interrupted(&self, generation: u64, event: BackendEvent) {
        let listeners = {
            let mut gate = self.gate();
            let Some(active) = gate.recording.as_mut() else {
                return;
            };
            if active.generation != generation {
                return;
            }
            active.paused = true;
            active.interrupted = true;
            gate.error_listeners
                .iter()
                .map(|(_, listener)| Arc::clone(listener))
                .collect::<Vec<_>>()
        };
        self.announce();
        if let BackendEvent::Failed(error) = event {
            for listener in listeners {
                listener(error.clone());
            }
        }
    }
}

#[derive(Clone)]
pub struct Recorder {
    shared: Arc<Shared>,
    handle: Arc<Handle>,
}

impl Recorder {
    pub fn new() -> Self {
        static PLATFORM: OnceLock<Arc<Shared>> = OnceLock::new();
        let shared = PLATFORM.get_or_init(|| share(crate::platform::default_backend(), false));
        Self {
            handle: shared.handle(),
            shared: Arc::clone(shared),
        }
    }

    pub fn with_backend(backend: impl Backend + 'static) -> Self {
        let shared = share(Arc::new(backend), true);
        Self {
            handle: shared.handle(),
            shared,
        }
    }

    fn disposed(&self) -> bool {
        self.handle.disposed.load(Ordering::Acquire)
    }

    fn lost_claim(&self) -> RecorderError {
        RecorderError::new(if self.disposed() {
            ErrorKind::NotAvailable
        } else {
            ErrorKind::Cancelled
        })
    }

    pub fn state(&self) -> RecordingState {
        self.shared.gate().state()
    }

    pub fn on_state_changed(
        &self,
        listener: impl Fn(RecordingState) + Send + Sync + 'static,
    ) -> Subscription {
        let id = {
            let mut gate = self.shared.gate();
            let id = gate.next_listener;
            gate.next_listener += 1;
            gate.listeners.push((id, Arc::new(listener)));
            id
        };
        let shared = Arc::clone(&self.shared);
        Subscription::new(move || {
            shared
                .gate()
                .listeners
                .retain(|(listener, _)| *listener != id);
        })
    }

    pub fn on_error(
        &self,
        listener: impl Fn(RecorderError) + Send + Sync + 'static,
    ) -> Subscription {
        let id = {
            let mut gate = self.shared.gate();
            let id = gate.next_listener;
            gate.next_listener += 1;
            gate.error_listeners.push((id, Arc::new(listener)));
            id
        };
        let shared = Arc::clone(&self.shared);
        Subscription::new(move || {
            shared
                .gate()
                .error_listeners
                .retain(|(listener, _)| *listener != id);
        })
    }

    pub(crate) fn on_interrupted(
        &self,
        listener: impl Fn() + Send + Sync + 'static,
    ) -> Subscription {
        let recorder = self.clone();
        self.on_state_changed(move |state| {
            if state == RecordingState::Paused && recorder.interrupted() {
                listener();
            }
        })
    }

    fn interrupted(&self) -> bool {
        self.shared
            .gate()
            .recording
            .as_ref()
            .is_some_and(|active| active.interrupted)
    }

    pub fn on_amplitude_changed(
        &self,
        interval: Duration,
        listener: impl Fn(Amplitude) + 'static,
    ) -> Subscription {
        let recorder = self.clone();
        let task = spawn(poll_amplitude(recorder, interval.max(MIN_POLL), listener));
        Subscription::new(move || drop(task))
    }

    pub fn is_recording(&self) -> bool {
        self.state() == RecordingState::Recording
    }

    pub fn is_paused(&self) -> bool {
        self.state() == RecordingState::Paused
    }

    pub fn check_permissions(&self) -> BackendFuture<'_, Result<PermissionState, RecorderError>> {
        if self.disposed() {
            return unavailable();
        }
        self.shared.backend.check_permissions()
    }

    pub fn request_permissions(&self) -> BackendFuture<'_, Result<PermissionState, RecorderError>> {
        if self.disposed() {
            return unavailable();
        }
        self.shared.backend.request_permissions()
    }

    pub fn list_input_devices(&self) -> BackendFuture<'_, Result<Vec<InputDevice>, RecorderError>> {
        if self.disposed() {
            return unavailable();
        }
        self.shared.backend.list_input_devices()
    }

    pub fn is_encoder_supported(
        &self,
        encoder: Encoder,
    ) -> BackendFuture<'_, Result<bool, RecorderError>> {
        if self.disposed() {
            return unavailable();
        }
        self.shared.backend.is_encoder_supported(encoder)
    }

    pub(crate) fn supports<'a>(
        &'a self,
        config: &'a RecordConfig,
    ) -> BackendFuture<'a, Result<bool, RecorderError>> {
        if self.disposed() {
            return unavailable();
        }
        self.shared.backend.supports(config)
    }

    pub fn start<'a>(
        &'a self,
        config: &'a RecordConfig,
        sink: ChunkSink,
    ) -> BackendFuture<'a, Result<(), RecorderError>> {
        Box::pin(async move {
            if let Some(error) = config_refusal(config) {
                return Err(error);
            }
            if self.disposed() {
                return Err(RecorderError::new(ErrorKind::NotAvailable));
            }
            let resolved = in_data_dir(config, nsh_core::data_dir().as_deref())?;
            let permission = match self.shared.backend.check_permissions().await {
                Ok(PermissionState::Undetermined) => {
                    self.shared.backend.request_permissions().await
                }
                answer => answer,
            }?;
            if permission != PermissionState::Granted {
                return Err(RecorderError::new(ErrorKind::PermissionDenied));
            }
            let generation = {
                let mut gate = self.shared.gate();
                if self.disposed() {
                    return Err(RecorderError::new(ErrorKind::NotAvailable));
                }
                if gate.recording.is_some() {
                    return Err(RecorderError::new(ErrorKind::InProgress));
                }
                let generation = gate.next_id;
                gate.next_id += 1;
                gate.recording = Some(Active {
                    generation,
                    owner: self.handle.id,
                    paused: false,
                    interrupted: false,
                    stopping: false,
                });
                generation
            };
            self.shared.announce();
            let supported = match self.shared.backend.supports(&resolved).await {
                Ok(supported) => supported,
                Err(error) => {
                    self.shared.release(generation);
                    return Err(error);
                }
            };
            if !supported {
                self.shared.release(generation);
                return Err(RecorderError::new(ErrorKind::FormatNotSupported));
            }
            if !self.shared.owns(generation) {
                return Err(self.lost_claim());
            }
            let events = events_for(&self.shared, generation);
            if let Err(error) = self.shared.backend.open(&resolved, sink, events).await {
                self.shared.release(generation);
                return Err(error);
            }
            if !self.shared.owns(generation) {
                let _ = self.shared.backend.cancel().await;
                return Err(self.lost_claim());
            }
            Ok(())
        })
    }

    pub fn pause(&self) -> Result<(), RecorderError> {
        let generation = {
            let gate = self.shared.gate();
            if self.disposed() {
                return Err(RecorderError::new(ErrorKind::NotAvailable));
            }
            let Some(active) = gate.recording.as_ref() else {
                return Err(RecorderError::new(ErrorKind::InvalidState));
            };
            if active.paused {
                return Err(RecorderError::new(ErrorKind::InvalidState));
            }
            active.generation
        };
        self.shared.backend.pause()?;
        let mut gate = self.shared.gate();
        if let Some(active) = gate.recording.as_mut()
            && active.generation == generation
            && !active.paused
        {
            active.paused = true;
        }
        drop(gate);
        self.shared.announce();
        Ok(())
    }

    pub fn resume(&self) -> Result<(), RecorderError> {
        let generation = {
            let gate = self.shared.gate();
            if self.disposed() {
                return Err(RecorderError::new(ErrorKind::NotAvailable));
            }
            let Some(active) = gate.recording.as_ref() else {
                return Err(RecorderError::new(ErrorKind::InvalidState));
            };
            if !active.paused {
                return Err(RecorderError::new(ErrorKind::InvalidState));
            }
            active.generation
        };
        self.shared.backend.resume()?;
        let mut gate = self.shared.gate();
        if let Some(active) = gate.recording.as_mut()
            && active.generation == generation
            && active.paused
        {
            active.paused = false;
            active.interrupted = false;
        }
        drop(gate);
        self.shared.announce();
        Ok(())
    }

    pub fn amplitude(&self) -> BackendFuture<'_, Result<Amplitude, RecorderError>> {
        Box::pin(async move {
            {
                let gate = self.shared.gate();
                if self.disposed() {
                    return Err(RecorderError::new(ErrorKind::NotAvailable));
                }
                if gate.recording.is_none() {
                    return Err(RecorderError::new(ErrorKind::InvalidState));
                }
            }
            self.shared.backend.amplitude().await
        })
    }

    pub fn stop(&self) -> BackendFuture<'_, Result<StoppedRecording, RecorderError>> {
        Box::pin(async move {
            let (generation, cancelled) = {
                let mut gate = self.shared.gate();
                if self.disposed() {
                    return Err(RecorderError::new(ErrorKind::NotAvailable));
                }
                let Some(active) = gate.recording.as_mut() else {
                    return Err(RecorderError::new(ErrorKind::InvalidState));
                };
                if active.stopping {
                    return Err(RecorderError::new(ErrorKind::InvalidState));
                }
                active.stopping = true;
                let generation = active.generation;
                let (sender, receiver) = oneshot::channel();
                gate.stop_waiting = Some(sender);
                (generation, receiver)
            };
            let race = StopRace {
                backend: self.shared.backend.stop(),
                cancelled,
            };
            match race.await {
                StopAnswer::Backend(answer) => {
                    let still_ours = {
                        let mut gate = self.shared.gate();
                        if matches!(&gate.recording, Some(active) if active.generation == generation)
                        {
                            gate.stop_waiting = None;
                            if answer.is_ok() {
                                gate.recording = None;
                            } else if let Some(active) = gate.recording.as_mut() {
                                active.stopping = false;
                            }
                            true
                        } else {
                            false
                        }
                    };
                    if still_ours {
                        self.shared.announce();
                        answer
                    } else {
                        Err(self.lost_claim())
                    }
                }
                StopAnswer::Cancelled(error) => Err(error),
            }
        })
    }

    pub fn cancel(&self) -> BackendFuture<'_, Result<(), RecorderError>> {
        Box::pin(async move {
            let waiting = {
                let mut gate = self.shared.gate();
                if self.disposed() {
                    return Err(RecorderError::new(ErrorKind::NotAvailable));
                }
                if gate.recording.is_none() {
                    return Err(RecorderError::new(ErrorKind::InvalidState));
                }
                gate.recording = None;
                gate.stop_waiting.take()
            };
            if let Some(sender) = waiting {
                let _ = sender.send(RecorderError::new(ErrorKind::Cancelled));
            }
            self.shared.announce();
            self.shared.backend.cancel().await
        })
    }

    pub fn dispose(&self) -> BackendFuture<'_, Result<(), RecorderError>> {
        Box::pin(async move {
            let recording = {
                let mut gate = self.shared.gate();
                if self.handle.disposed.swap(true, Ordering::AcqRel) {
                    return Err(RecorderError::new(ErrorKind::NotAvailable));
                }
                let mine =
                    matches!(&gate.recording, Some(active) if active.owner == self.handle.id);
                if mine {
                    if let Some(sender) = gate.stop_waiting.take() {
                        let _ = sender.send(RecorderError::new(ErrorKind::Cancelled));
                    }
                    gate.recording = None;
                }
                mine
            };
            self.shared.announce();
            let cancel_error = if recording {
                self.shared.backend.cancel().await.err()
            } else {
                None
            };
            let disposed = if self.shared.owns_backend {
                self.shared.backend.dispose().await
            } else {
                Ok(())
            };
            match (cancel_error, disposed) {
                (Some(error), _) => Err(error),
                (None, answer) => answer,
            }
        })
    }
}

#[must_use = "a dropped subscription stops listening at once"]
pub struct Subscription {
    end: Option<Box<dyn FnOnce()>>,
}

impl Subscription {
    fn new(end: impl FnOnce() + 'static) -> Self {
        Self {
            end: Some(Box::new(end)),
        }
    }

    pub fn stop(self) {
        drop(self);
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(end) = self.end.take() {
            end();
        }
    }
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Subscription")
    }
}

const MIN_POLL: Duration = Duration::from_millis(10);

async fn poll_amplitude(recorder: Recorder, interval: Duration, listener: impl Fn(Amplitude)) {
    loop {
        timer(interval).await;
        match recorder.amplitude().await {
            Ok(amplitude) => listener(amplitude),
            Err(error) if error.kind() == ErrorKind::NotAvailable => return,
            Err(_) => {}
        }
    }
}

impl Default for Recorder {
    fn default() -> Self {
        Self::new()
    }
}

enum StopAnswer {
    Backend(Result<StoppedRecording, RecorderError>),
    Cancelled(RecorderError),
}

struct StopRace<'a> {
    backend: BackendFuture<'a, Result<StoppedRecording, RecorderError>>,
    cancelled: oneshot::Receiver<RecorderError>,
}

impl Future for StopRace<'_> {
    type Output = StopAnswer;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<StopAnswer> {
        let this = self.get_mut();
        if let Poll::Ready(answer) = this.backend.as_mut().poll(cx) {
            return Poll::Ready(StopAnswer::Backend(answer));
        }
        match Pin::new(&mut this.cancelled).poll(cx) {
            Poll::Ready(Ok(error)) => Poll::Ready(StopAnswer::Cancelled(error)),
            Poll::Ready(Err(_)) => Poll::Ready(StopAnswer::Cancelled(RecorderError::new(
                ErrorKind::Cancelled,
            ))),
            Poll::Pending => Poll::Pending,
        }
    }
}

fn config_refusal(config: &RecordConfig) -> Option<RecorderError> {
    let pcm = matches!(config.encoder, Encoder::Pcm16bits | Encoder::Wav);
    let invalid = config.sample_rate == 0
        || config.channels == 0
        || config.channels > 2
        || (config.bit_rate == 0 && !pcm)
        || matches!(&config.device_id, Some(id) if id.trim().is_empty())
        || matches!(&config.output, Output::File { path } if path.trim().is_empty());
    invalid.then(|| RecorderError::new(ErrorKind::InvalidArgument))
}

fn share(backend: Arc<dyn Backend>, owns_backend: bool) -> Arc<Shared> {
    Arc::new(Shared {
        backend,
        owns_backend,
        handles: AtomicU64::new(0),
        gate: Mutex::new(Gate::default()),
    })
}

fn events_for(shared: &Arc<Shared>, generation: u64) -> EventSink {
    let shared = Arc::downgrade(shared);
    Arc::new(move |event| {
        if let Some(shared) = shared.upgrade() {
            shared.interrupted(generation, event);
        }
    })
}

fn in_data_dir<'a>(
    config: &'a RecordConfig,
    data_dir: Option<&Path>,
) -> Result<Cow<'a, RecordConfig>, RecorderError> {
    let (Output::File { path }, Some(data_dir)) = (&config.output, data_dir) else {
        return Ok(Cow::Borrowed(config));
    };
    if !Path::new(path).is_relative() {
        return Ok(Cow::Borrowed(config));
    }
    let full = data_dir.join(path);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).map_err(RecorderError::from_io)?;
    }
    let mut resolved = config.clone();
    resolved.output = Output::File {
        path: full.to_string_lossy().into_owned(),
    };
    Ok(Cow::Owned(resolved))
}

fn unavailable<T: 'static>() -> BackendFuture<'static, Result<T, RecorderError>> {
    Box::pin(ready(Err(RecorderError::new(ErrorKind::NotAvailable))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeBackend;

    fn silent() -> ChunkSink {
        Arc::new(|_| {})
    }

    #[tokio::test]
    async fn disposing_one_handle_leaves_the_recording_of_another() {
        let shared = share(Arc::new(FakeBackend::new()), false);
        let handle = || Recorder {
            handle: shared.handle(),
            shared: Arc::clone(&shared),
        };
        let (one, other) = (handle(), handle());
        one.start(&RecordConfig::default(), silent()).await.unwrap();
        other.dispose().await.unwrap();
        assert_eq!(one.state(), RecordingState::Recording);
        one.dispose().await.unwrap();
        assert_eq!(one.state(), RecordingState::Idle);
    }

    #[tokio::test]
    async fn an_interruption_pauses_and_only_a_failure_is_reported() {
        let fake = FakeBackend::new();
        let recorder = Recorder::with_backend(fake.clone());
        let heard = Arc::new(Mutex::new(Vec::new()));
        let into = Arc::clone(&heard);
        let listening = recorder.on_error(move |error| into.lock().unwrap().push(error.kind()));
        recorder
            .start(&RecordConfig::default(), silent())
            .await
            .unwrap();
        assert!(fake.interrupt());
        assert_eq!(recorder.state(), RecordingState::Paused);
        recorder.resume().unwrap();
        assert!(fake.fail(RecorderError::new(ErrorKind::NotAvailable)));
        assert_eq!(recorder.state(), RecordingState::Paused);
        assert_eq!(*heard.lock().unwrap(), vec![ErrorKind::NotAvailable]);
        drop(listening);
    }

    fn file(path: &str) -> RecordConfig {
        RecordConfig {
            output: Output::File {
                path: path.to_owned(),
            },
            ..RecordConfig::default()
        }
    }

    #[test]
    fn a_relative_path_lands_in_the_app_data_directory() {
        let data = std::env::temp_dir().join("nsh-microphone-data");
        let config = file("takes/note.m4a");
        let resolved = in_data_dir(&config, Some(&data)).unwrap();
        assert_eq!(
            resolved.output,
            file(&data.join("takes/note.m4a").to_string_lossy()).output
        );
        assert!(data.join("takes").is_dir());
    }

    #[test]
    fn an_absolute_path_and_a_host_without_a_data_directory_keep_the_path() {
        let absolute = std::env::temp_dir().join("note.m4a");
        let config = file(&absolute.to_string_lossy());
        let resolved = in_data_dir(&config, Some(Path::new("/data"))).unwrap();
        assert_eq!(resolved.output, config.output);
        let relative = file("note.m4a");
        assert_eq!(
            in_data_dir(&relative, None).unwrap().output,
            relative.output
        );
    }
}
