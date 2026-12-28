use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak, mpsc},
    thread,
    time::{Duration, Instant},
};

use crate::{
    backend::{BackendEvent, ChunkSink, EventSink},
    error::{ErrorKind, RecorderError},
    options::{Amplitude, AudioChunk, RecordConfig, StoppedRecording},
    pipeline::{Pipeline, unheard},
    watch::STALL,
};

const OPEN_WINDOW: Duration = Duration::from_secs(10);
const FINISH_WINDOW: Duration = Duration::from_secs(30);

pub(crate) trait Encode {
    fn write(&mut self, samples: &[i16]) -> Result<(), RecorderError>;
    fn finish(self: Box<Self>) -> Result<(), RecorderError>;
}

pub(crate) struct Format {
    pub(crate) rate: u32,
    pub(crate) channels: u16,
}

pub(crate) type Opened = Result<(Box<dyn Encode>, Format), RecorderError>;

pub(crate) type OpenEncoder = Box<dyn FnOnce(PathBuf) -> Opened + Send>;

enum Command {
    Write(Vec<i16>),
    Finish,
    Discard,
}

struct Writer {
    path: String,
    commands: mpsc::Sender<Command>,
    done: mpsc::Receiver<Result<(), RecorderError>>,
}

struct State {
    pipeline: Pipeline,
    paused: bool,
    closed: bool,
    silenced: bool,
    lost: bool,
    pulses: u64,
    heard: Instant,
    frames: u64,
    failure: Option<RecorderError>,
    writer: Option<Writer>,
}

pub(crate) struct Take {
    rate: u32,
    channels: u16,
    file: bool,
    sink: ChunkSink,
    events: EventSink,
    state: Mutex<State>,
}

fn broken() -> RecorderError {
    RecorderError::new(ErrorKind::Backend)
}

fn write_loop(
    path: String,
    open: OpenEncoder,
    source: Format,
    commands: mpsc::Receiver<Command>,
    answers: mpsc::Sender<Result<(), RecorderError>>,
    failed: impl Fn(RecorderError),
) {
    let (mut encoder, format) = match open(PathBuf::from(&path)) {
        Ok(opened) => opened,
        Err(error) => {
            let _ = answers.send(Err(error));
            return;
        }
    };
    if answers.send(Ok(())).is_err() {
        return;
    }
    let mut converter = (format.rate != source.rate || format.channels != source.channels)
        .then(|| Pipeline::new(format.rate, format.channels));
    let mut healthy = true;
    for command in &commands {
        match command {
            Command::Write(samples) if healthy => {
                let samples = match converter.as_mut() {
                    Some(converter) => {
                        let floats: Vec<f32> =
                            samples.iter().map(|s| f32::from(*s) / 32768.0).collect();
                        converter.process(&floats, source.rate, source.channels)
                    }
                    None => samples,
                };
                if let Err(error) = encoder.write(&samples) {
                    healthy = false;
                    failed(error);
                }
            }
            Command::Write(_) => {}
            Command::Finish => break,
            Command::Discard => {
                drop(encoder);
                let _ = std::fs::remove_file(&path);
                let _ = answers.send(Ok(()));
                return;
            }
        }
    }
    let rest = converter.as_mut().map(Pipeline::tail).unwrap_or_default();
    if healthy && !rest.is_empty() {
        let _ = encoder.write(&rest);
    }
    let _ = answers.send(encoder.finish());
}

impl Take {
    pub(crate) fn new(config: &RecordConfig, sink: ChunkSink, events: EventSink) -> Arc<Self> {
        Arc::new(Self {
            rate: config.sample_rate,
            channels: config.channels,
            file: matches!(config.output, crate::options::Output::File { .. }),
            sink,
            events,
            state: Mutex::new(State {
                pipeline: Pipeline::new(config.sample_rate, config.channels),
                paused: true,
                closed: false,
                silenced: false,
                lost: false,
                pulses: 0,
                heard: Instant::now(),
                frames: 0,
                failure: None,
                writer: None,
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn open_file(
        self: &Arc<Self>,
        path: &str,
        open: OpenEncoder,
    ) -> Result<(), RecorderError> {
        let (commands, incoming) = mpsc::channel();
        let (answers, done) = mpsc::channel();
        let take: Weak<Take> = Arc::downgrade(self);
        let source = Format {
            rate: self.rate,
            channels: self.channels,
        };
        let target = path.to_owned();
        thread::Builder::new()
            .name("nsh-microphone-writer".to_owned())
            .spawn(move || {
                write_loop(target, open, source, incoming, answers, move |error| {
                    if let Some(take) = take.upgrade() {
                        take.fail(error);
                    }
                });
            })
            .map_err(RecorderError::from_io)?;
        done.recv_timeout(OPEN_WINDOW).map_err(|_| broken())??;
        self.state().writer = Some(Writer {
            path: path.to_owned(),
            commands,
            done,
        });
        Ok(())
    }

    pub(crate) fn push(&self, input: &[f32], rate: u32, channels: u16) {
        let chunk = {
            let mut state = self.state();
            if state.closed || state.failure.is_some() || input.is_empty() {
                return;
            }
            state.pulses += 1;
            state.heard = Instant::now();
            if state.paused {
                return;
            }
            let data = state.pipeline.process(input, rate, channels);
            if data.is_empty() {
                return;
            }
            state.frames += (data.len() / usize::from(self.channels.max(1))) as u64;
            if let Some(writer) = &state.writer {
                let _ = writer.commands.send(Command::Write(data.clone()));
            }
            AudioChunk {
                data,
                sample_rate: self.rate,
                channels: self.channels,
            }
        };
        (self.sink)(chunk);
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        let mut state = self.state();
        state.paused = paused;
        state.silenced = false;
        if !paused {
            state.heard = Instant::now();
        }
    }

    #[cfg_attr(
        any(target_os = "macos", not(target_vendor = "apple")),
        allow(dead_code)
    )]
    pub(crate) fn interrupt(&self) {
        {
            let mut state = self.state();
            if state.closed || state.paused {
                return;
            }
            state.paused = true;
        }
        (self.events)(BackendEvent::Interrupted);
    }

    pub(crate) fn report_silence(&self) {
        {
            let mut state = self.state();
            if state.closed || state.paused {
                return;
            }
            state.paused = true;
            state.silenced = true;
        }
        (self.events)(BackendEvent::Interrupted);
    }

    pub(crate) fn over(&self) -> bool {
        let state = self.state();
        state.closed || state.failure.is_some()
    }

    pub(crate) fn expects_sound(&self) -> bool {
        let state = self.state();
        !state.closed && state.failure.is_none() && (!state.paused || state.silenced)
    }

    pub(crate) fn pulses(&self) -> u64 {
        self.state().pulses
    }

    pub(crate) fn lose(&self) {
        self.state().lost = true;
    }

    pub(crate) fn stopping(&self) {
        if self.expects_sound() {
            let mut state = self.state();
            state.lost |= state.heard.elapsed() >= STALL;
        }
    }

    fn unheard(&self) -> bool {
        let state = self.state();
        unheard(state.lost, state.frames, self.rate)
    }

    pub(crate) fn fail(&self, error: RecorderError) {
        {
            let mut state = self.state();
            if state.closed || state.failure.is_some() {
                return;
            }
            state.failure = Some(error.clone());
            state.lost = true;
        }
        (self.events)(BackendEvent::Failed(error));
    }

    pub(crate) fn failure(&self) -> Option<RecorderError> {
        self.state().failure.clone()
    }

    pub(crate) fn lost_stream(&self) -> Option<RecorderError> {
        if self.file || self.unheard() {
            None
        } else {
            self.failure()
        }
    }

    pub(crate) fn amplitude(&self) -> Result<Amplitude, RecorderError> {
        let state = self.state();
        match &state.failure {
            Some(error) => Err(error.clone()),
            None => Ok(state.pipeline.level()),
        }
    }

    pub(crate) fn finish(&self) -> Result<StoppedRecording, RecorderError> {
        let unheard = self.unheard();
        let (writer, frames) = {
            let mut state = self.state();
            state.closed = true;
            (state.writer.take(), state.frames)
        };
        let rate = u64::from(self.rate.max(1));
        let duration_ms = Some((frames * 1000 + rate / 2) / rate);
        let Some(writer) = writer else {
            if unheard {
                return Err(broken());
            }
            return Ok(StoppedRecording {
                path: None,
                duration_ms,
            });
        };
        writer
            .commands
            .send(Command::Finish)
            .map_err(|_| broken())?;
        let ended = writer
            .done
            .recv_timeout(FINISH_WINDOW)
            .map_err(|_| broken())
            .and_then(|ended| ended);
        if unheard {
            return Err(broken());
        }
        ended?;
        Ok(StoppedRecording {
            path: Some(writer.path),
            duration_ms,
        })
    }

    pub(crate) fn discard(&self) {
        let writer = {
            let mut state = self.state();
            state.closed = true;
            state.writer.take()
        };
        if let Some(writer) = writer
            && writer.commands.send(Command::Discard).is_ok()
        {
            let _ = writer.done.recv_timeout(FINISH_WINDOW);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{options::Output, wav::WavFile};

    fn scratch(name: &str) -> String {
        let path = std::env::temp_dir().join(format!("nsh-microphone-take-{name}"));
        let _ = std::fs::remove_file(&path);
        path.to_string_lossy().into_owned()
    }

    fn take(path: &str, events: Arc<Mutex<Vec<BackendEvent>>>) -> Arc<Take> {
        let config = RecordConfig {
            sample_rate: 8_000,
            output: Output::File {
                path: path.to_owned(),
            },
            ..RecordConfig::default()
        };
        let take = Take::new(
            &config,
            Arc::new(|_| {}),
            Arc::new(move |event| events.lock().unwrap().push(event)),
        );
        take.open_file(path, wav(8_000)).unwrap();
        take.set_paused(false);
        take
    }

    fn wav(rate: u32) -> OpenEncoder {
        Box::new(move |path| {
            let file = WavFile::create(&path, rate, 1)?;
            Ok((
                Box::new(file) as Box<dyn Encode>,
                Format { rate, channels: 1 },
            ))
        })
    }

    #[test]
    fn a_failed_device_still_leaves_the_recorded_audio() {
        let path = scratch("failed.wav");
        let events = Arc::default();
        let take = take(&path, Arc::clone(&events));
        take.push(&[0.25; 8_000], 8_000, 1);
        take.fail(RecorderError::new(ErrorKind::NotAvailable));
        take.push(&[0.25; 8_000], 8_000, 1);
        assert_eq!(take.lost_stream(), None);
        let stopped = take.finish().unwrap();
        assert_eq!(stopped.path.as_deref(), Some(path.as_str()));
        assert_eq!(stopped.duration_ms, Some(1000));
        assert_eq!(std::fs::read(&path).unwrap().len(), 44 + 16_000);
        assert_eq!(events.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_long_take_is_readable_before_it_is_stopped() {
        let path = scratch("growing.wav");
        let take = take(&path, Arc::default());
        for _ in 0..4 {
            take.push(&[0.25; 8_000], 8_000, 1);
        }
        let mut declared = 0;
        for _ in 0..200 {
            let data = std::fs::read(&path).unwrap();
            declared = u32::from_le_bytes([data[40], data[41], data[42], data[43]]);
            if declared >= 56_000 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(declared >= 56_000, "{declared}");
        take.discard();
        assert!(!std::path::Path::new(&path).exists());
    }

    #[test]
    fn a_path_that_cannot_be_written_is_refused_when_opened() {
        let take = Take::new(&RecordConfig::default(), Arc::new(|_| {}), Arc::new(|_| {}));
        let error = take
            .open_file("/nsh-microphone-missing/dir/take.wav", wav(8_000))
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Backend);
        assert!(error.status().is_some());
    }
}
