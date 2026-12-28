use std::time::{Duration, Instant};

use crate::{
    error::{ErrorKind, RecorderError},
    session::Restarts,
    take::Take,
};

pub(crate) const STALL: Duration = Duration::from_millis(500);
#[cfg(not(target_os = "android"))]
pub(crate) const TICK: Duration = Duration::from_millis(100);
const GRACE: Duration = Duration::from_secs(2);
const AWAY: Duration = Duration::from_secs(1);
const RETRY: Duration = Duration::from_millis(500);

pub(crate) struct Watch {
    most: u32,
    restarts: Restarts,
    pulses: u64,
    heard: Instant,
    opened: Instant,
    fresh: bool,
    lost: bool,
    told: bool,
    due: Option<Instant>,
    refused: u32,
    reason: Option<RecorderError>,
}

impl Watch {
    pub(crate) fn new(most: u32, now: Instant) -> Self {
        Self {
            most,
            restarts: Restarts::default(),
            pulses: 0,
            heard: now,
            opened: now,
            fresh: true,
            lost: false,
            told: false,
            due: None,
            refused: 0,
            reason: None,
        }
    }

    pub(crate) fn rest(&mut self, now: Instant) {
        self.heard = now;
        self.opened = now;
        self.fresh = true;
    }

    pub(crate) fn check(
        &mut self,
        take: &Take,
        broken: bool,
        now: Instant,
        reopen: impl FnOnce() -> Result<(), RecorderError>,
    ) {
        if take.over() {
            return;
        }
        let pulses = take.pulses();
        if pulses != self.pulses {
            self.pulses = pulses;
            self.heard = now;
            self.fresh = false;
            self.lost = false;
            self.told = false;
            self.reason = None;
        }
        let listening = take.expects_sound();
        if !listening {
            self.rest(now);
        }
        let stalled = if self.fresh {
            now.duration_since(self.opened) >= GRACE
        } else {
            now.duration_since(self.heard) >= STALL
        };
        if broken || (listening && self.due.is_none() && stalled) {
            self.lost = true;
            take.lose();
            self.due.get_or_insert(now);
        }
        if self.due.is_some_and(|due| now >= due) {
            if !self.restarts.allow(self.most, now) {
                let reason = self.reason.take();
                take.fail(reason.unwrap_or_else(|| RecorderError::new(ErrorKind::NotAvailable)));
                return;
            }
            match reopen() {
                Ok(()) => {
                    self.due = None;
                    self.refused = 0;
                    self.opened = now;
                    self.fresh = true;
                }
                Err(error) => {
                    self.refused += 1;
                    self.due = Some(now + RETRY * self.refused);
                    self.reason = Some(error);
                }
            }
        }
        if self.lost && !self.told && listening && now.duration_since(self.heard) > AWAY {
            self.told = true;
            take.report_silence();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::{
        backend::BackendEvent,
        options::{Output, RecordConfig},
        take::{Encode, Format, OpenEncoder},
        wav::WavFile,
    };

    const RATE: u32 = 8_000;
    const FIRST: [f32; 328] = [0.25; 328];
    const BLOCK: [f32; 800] = [0.25; 800];

    #[derive(Clone, Copy, PartialEq)]
    enum Scripted {
        Sound,
        Nothing,
        Dead,
    }

    struct Run {
        take: Arc<Take>,
        events: Arc<Mutex<Vec<BackendEvent>>>,
        watch: Watch,
        start: Instant,
        at: u64,
        reopens: Vec<u64>,
        path: Option<String>,
    }

    impl Run {
        fn new(path: Option<&str>) -> Self {
            let path = path.map(|name| {
                let path = std::env::temp_dir().join(format!("nsh-microphone-watch-{name}"));
                let _ = std::fs::remove_file(&path);
                path.to_string_lossy().into_owned()
            });
            let config = RecordConfig {
                sample_rate: RATE,
                output: path
                    .clone()
                    .map_or(Output::Stream, |path| Output::File { path }),
                ..RecordConfig::default()
            };
            let events: Arc<Mutex<Vec<BackendEvent>>> = Arc::default();
            let into = Arc::clone(&events);
            let take = Take::new(
                &config,
                Arc::new(|_| {}),
                Arc::new(move |event| into.lock().unwrap().push(event)),
            );
            if let Some(path) = &path {
                let open: OpenEncoder = Box::new(|path| {
                    let file = WavFile::create(&path, RATE, 1)?;
                    Ok((
                        Box::new(file) as Box<dyn Encode>,
                        Format {
                            rate: RATE,
                            channels: 1,
                        },
                    ))
                });
                take.open_file(path, open).unwrap();
            }
            take.set_paused(false);
            let start = Instant::now();
            Self {
                take,
                events,
                watch: Watch::new(3, start),
                start,
                at: 0,
                reopens: Vec::new(),
                path,
            }
        }

        fn play(&mut self, until: u64, input: Scripted, opens: bool) {
            while self.at < until {
                self.at += 100;
                if input == Scripted::Sound {
                    self.take.push(&BLOCK, RATE, 1);
                }
                let at = self.at;
                let reopens = &mut self.reopens;
                self.watch.check(
                    &self.take,
                    input == Scripted::Dead,
                    self.start + Duration::from_millis(at),
                    || {
                        reopens.push(at);
                        if opens {
                            Ok(())
                        } else {
                            Err(RecorderError::new(ErrorKind::Backend))
                        }
                    },
                );
            }
        }

        fn first_buffer(&mut self) {
            self.take.push(&FIRST, RATE, 1);
            self.play(100, Scripted::Nothing, true);
        }

        fn events(&self) -> Vec<BackendEvent> {
            self.events.lock().unwrap().clone()
        }
    }

    #[test]
    fn an_input_that_dies_and_comes_back_goes_on_without_a_word() {
        let mut run = Run::new(Some("back.wav"));
        run.first_buffer();
        run.play(200, Scripted::Dead, true);
        run.play(500, Scripted::Nothing, true);
        run.play(1500, Scripted::Sound, true);
        assert_eq!(run.reopens, [200]);
        assert!(run.events().is_empty());
        let stopped = run.take.finish().unwrap();
        assert_eq!(stopped.duration_ms, Some(1041));
    }

    #[test]
    fn an_input_that_never_comes_back_fails_a_take_without_usable_sound() {
        for name in [Some("never.wav"), None] {
            let mut run = Run::new(name);
            run.first_buffer();
            run.play(200, Scripted::Dead, false);
            run.play(5000, Scripted::Nothing, false);
            assert_eq!(run.reopens, [200, 700, 1700]);
            assert_eq!(
                run.events(),
                [
                    BackendEvent::Interrupted,
                    BackendEvent::Failed(RecorderError::new(ErrorKind::Backend)),
                ]
            );
            run.take.stopping();
            assert_eq!(run.take.lost_stream(), None);
            let error = run.take.finish().unwrap_err();
            assert_eq!(error.code(), "ERR_MICROPHONE_BACKEND");
            if let Some(path) = &run.path {
                assert_eq!(std::fs::read(path).unwrap().len(), 44 + 2 * FIRST.len());
            }
        }
    }

    #[test]
    fn an_input_that_never_comes_back_keeps_the_sound_it_gave() {
        let mut run = Run::new(Some("kept.wav"));
        run.play(1000, Scripted::Sound, true);
        run.play(1100, Scripted::Dead, false);
        run.play(6000, Scripted::Nothing, false);
        assert_eq!(run.events().len(), 2);
        let stopped = run.take.finish().unwrap();
        assert_eq!(stopped.duration_ms, Some(1000));
    }

    #[test]
    fn an_input_that_stalls_without_an_error_is_opened_again() {
        let mut run = Run::new(None);
        run.first_buffer();
        run.play(400, Scripted::Nothing, true);
        assert!(run.reopens.is_empty());
        run.play(900, Scripted::Nothing, true);
        assert_eq!(run.reopens, [600]);
        assert!(run.events().is_empty());
        run.play(1200, Scripted::Nothing, true);
        assert_eq!(run.events(), [BackendEvent::Interrupted]);
        run.play(2600, Scripted::Nothing, true);
        assert_eq!(run.reopens, [600, 2600]);
        run.take.set_paused(false);
        run.play(3600, Scripted::Sound, true);
        assert_eq!(run.events(), [BackendEvent::Interrupted]);
        assert_eq!(run.take.finish().unwrap().duration_ms, Some(1041));
    }

    #[test]
    fn a_stall_that_never_ends_gives_up_at_the_restart_limit() {
        let mut run = Run::new(None);
        run.first_buffer();
        run.play(20_000, Scripted::Nothing, true);
        assert_eq!(run.reopens, [600, 2600, 4600]);
        assert_eq!(
            run.events().last(),
            Some(&BackendEvent::Failed(RecorderError::new(
                ErrorKind::NotAvailable
            )))
        );
        assert_eq!(run.take.finish().unwrap_err().kind(), ErrorKind::Backend);
    }

    #[test]
    fn a_slow_first_buffer_and_a_pause_are_not_a_lost_input() {
        let mut run = Run::new(None);
        run.play(1900, Scripted::Nothing, true);
        run.play(2400, Scripted::Sound, true);
        run.take.set_paused(true);
        run.play(9000, Scripted::Nothing, true);
        run.take.set_paused(false);
        run.play(9500, Scripted::Nothing, true);
        assert!(run.reopens.is_empty());
        assert!(run.events().is_empty());
    }

    #[test]
    fn a_stop_during_a_silent_stall_is_not_a_success() {
        let run = Run::new(None);
        run.take.push(&FIRST, RATE, 1);
        std::thread::sleep(STALL);
        run.take.stopping();
        assert_eq!(run.take.finish().unwrap_err().kind(), ErrorKind::Backend);
    }

    #[test]
    fn a_short_take_of_a_healthy_input_is_a_success() {
        let run = Run::new(None);
        run.take.push(&FIRST, RATE, 1);
        run.take.stopping();
        assert_eq!(run.take.finish().unwrap().duration_ms, Some(41));
    }
}
