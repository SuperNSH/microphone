use std::sync::Arc;

use nsh_base::theme;
use nsh_core::element::desktop::window;
use nsh_core::prelude::*;
use nsh_microphone::{Encoder, FakeBackend, Output, RecordConfig, Recorder};

#[native_module("rust-app/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

#[component]
pub fn App() -> impl IntoElement {
    window()
        .id("main")
        .content(|| screen(Recorder::with_backend(FakeBackend::new())))
}

pub fn screen(recorder: Recorder) -> impl IntoElement {
    let owner = Owner::current();
    let status = signal("idle".to_owned());
    let inflight = stored(None::<Spawned<()>>);

    let on_record = {
        let recorder = recorder.clone();
        move || {
            let recorder = recorder.clone();
            status.set("starting".to_owned());
            let task = owner.run(|| {
                spawn(async move {
                    let config = RecordConfig {
                        encoder: Encoder::Wav,
                        output: Output::File {
                            path: "note.wav".to_owned(),
                        },
                        ..RecordConfig::default()
                    };
                    match recorder.start(&config, Arc::new(|_| {})).await {
                        Ok(()) => status.set("recording".to_owned()),
                        Err(error) => status.set(error.code().to_owned()),
                    }
                })
            });
            drop(inflight.replace(Some(task)));
        }
    };

    let on_stop = {
        let recorder = recorder.clone();
        move || {
            let recorder = recorder.clone();
            status.set("stopping".to_owned());
            let task = owner.run(|| {
                spawn(async move {
                    match recorder.stop().await {
                        Ok(stopped) => status.set(format!(
                            "stopped {}",
                            stopped.path.unwrap_or_else(|| "without a file".to_owned())
                        )),
                        Err(error) => status.set(error.code().to_owned()),
                    }
                })
            });
            drop(inflight.replace(Some(task)));
        }
    };

    view()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_6()
        .bg(move || theme().background)
        .text_color(move || theme().foreground)
        .child(text("nsh-microphone"))
        .child(text(move || status.get()))
        .child(
            view()
                .test_id("record")
                .role(AccessibilityRole::Button)
                .label("Record")
                .on_press(on_record)
                .child(text("Record")),
        )
        .child(
            view()
                .test_id("stop")
                .role(AccessibilityRole::Button)
                .label("Stop")
                .on_press(on_stop)
                .child(text("Stop")),
        )
}
