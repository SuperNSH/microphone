use std::sync::OnceLock;
use std::time::SystemTime;

use nsh_core::prelude::*;
use nsh_engine::{Clock, EngineConfig, Root};
use nsh_microphone::{FakeBackend, Recorder};
use nsh_testing::Headless;

static FAKE: OnceLock<FakeBackend> = OnceLock::new();

fn fake() -> FakeBackend {
    FAKE.get_or_init(FakeBackend::new).clone()
}

#[component]
pub fn TestApp() -> impl IntoElement {
    rust_app::screen(Recorder::with_backend(fake()))
}

#[test]
fn records_and_stops_with_the_fake_backend() -> Result<(), String> {
    let backend = fake();
    let config = EngineConfig {
        clock: Clock::manual(SystemTime::UNIX_EPOCH),
        ..EngineConfig::new(Root::of::<TestApp>())
    };
    let mut app = Headless::start(config).map_err(|e| format!("the engine did not start: {e}"))?;
    app.wait_for("idle")?;

    app.press("id:record").map_err(|e| e.to_string())?;
    app.wait_for("recording")?;
    assert_eq!(backend.starts(), 1);

    app.press("id:stop").map_err(|e| e.to_string())?;
    app.wait_for("stopped recording.m4a")?;
    assert_eq!(backend.stops(), 1);
    Ok(())
}
