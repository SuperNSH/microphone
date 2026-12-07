use std::{cell::Cell, rc::Rc};

use nsh_core::platform::Lifecycle;
use nsh_core::prelude::*;

use crate::{error::RecorderError, options::PermissionState, recorder::Recorder};

#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Availability {
    pub permission: PermissionState,
    pub has_input_device: bool,
}

impl Default for Availability {
    fn default() -> Self {
        Self {
            permission: PermissionState::Undetermined,
            has_input_device: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AvailabilityState {
    Checking,
    Ready(Availability),
    Failed(RecorderError),
}

#[derive(Clone, Copy)]
pub struct MicrophoneAvailability {
    state: Signal<AvailabilityState>,
    refresh: Stored<Rc<dyn Fn()>>,
}

impl MicrophoneAvailability {
    pub fn state(&self) -> AvailabilityState {
        self.state.get()
    }

    pub fn refresh(&self) {
        let check = self.refresh.get();
        check();
    }
}

pub fn use_microphone_availability() -> MicrophoneAvailability {
    use_microphone_availability_for(Recorder::new())
}

pub fn use_microphone_availability_for(recorder: Recorder) -> MicrophoneAvailability {
    let owner = Owner::current();
    let state = signal(AvailabilityState::Checking);
    let inflight = stored(None::<Spawned<()>>);
    let gone = Rc::new(Cell::new(false));
    let check: Rc<dyn Fn()> = {
        let gone = Rc::clone(&gone);
        Rc::new(move || {
            if gone.get() {
                return;
            }
            let recorder = recorder.clone();
            let task = owner.run(|| {
                spawn(async move {
                    let answer = match read(&recorder).await {
                        Ok(availability) => AvailabilityState::Ready(availability),
                        Err(error) => AvailabilityState::Failed(error),
                    };
                    state.set(answer);
                })
            });
            drop(inflight.replace(Some(task)));
        })
    };
    let on_foreground = check.clone();
    effect(move || {
        if lifecycle() == Lifecycle::Active {
            on_foreground();
        }
    });
    cleanup({
        let gone = Rc::clone(&gone);
        move || {
            gone.set(true);
            drop(inflight.replace(None));
        }
    });
    MicrophoneAvailability {
        state,
        refresh: stored(check),
    }
}

async fn read(recorder: &Recorder) -> Result<Availability, RecorderError> {
    Ok(Availability {
        permission: recorder.check_permissions().await?,
        has_input_device: !recorder.list_input_devices().await?.is_empty(),
    })
}
