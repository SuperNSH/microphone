#![cfg(not(target_arch = "wasm32"))]

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use nsh_microphone::{
    AudioChunk, ChunkSink, Encoder, ErrorKind, Output, PermissionState, RecordConfig, Recorder,
    RecordingState,
};

#[derive(Default, Clone)]
struct Heard(Arc<Mutex<(usize, usize, u16)>>);

impl Heard {
    fn sink(&self) -> ChunkSink {
        let heard = self.clone();
        Arc::new(move |chunk: AudioChunk| {
            let mut state = heard.0.lock().unwrap_or_else(PoisonError::into_inner);
            state.0 += 1;
            state.1 += chunk.data.len();
            state.2 = chunk
                .data
                .iter()
                .map(|sample| sample.unsigned_abs())
                .fold(state.2, u16::max);
        })
    }

    fn read(&self) -> (usize, usize, u16) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("nsh-microphone-device");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    let _ = std::fs::remove_file(&path);
    path
}

fn file(encoder: Encoder, path: &Path) -> RecordConfig {
    let mut config = RecordConfig::default();
    config.encoder = encoder;
    config.output = Output::File {
        path: path.to_string_lossy().into_owned(),
    };
    config
}

async fn wait(milliseconds: u64) {
    tokio::time::sleep(Duration::from_millis(milliseconds)).await;
}

#[tokio::test]
#[ignore = "needs a microphone"]
async fn the_default_config_streams_audio() {
    let recorder = Recorder::new();
    assert_eq!(
        recorder.request_permissions().await.unwrap(),
        PermissionState::Granted
    );
    let heard = Heard::default();
    recorder
        .start(&RecordConfig::default(), heard.sink())
        .await
        .unwrap();
    wait(1500).await;
    let stopped = recorder.stop().await.unwrap();
    assert_eq!(stopped.path, None);
    assert!(stopped.duration_ms.unwrap() >= 700, "{stopped:?}");
    let (chunks, samples, peak) = heard.read();
    assert!(chunks > 0 && samples > 22_050, "{chunks} {samples}");
    if std::env::var_os("MICROPHONE_TONE").is_some() {
        assert!(peak > 500, "the tone arrives, peak {peak}");
    }
}

#[tokio::test]
#[ignore = "needs a microphone"]
async fn a_wav_file_grows_while_recording() {
    let recorder = Recorder::new();
    let path = scratch("grows.wav");
    recorder
        .start(&file(Encoder::Wav, &path), Heard::default().sink())
        .await
        .unwrap();
    wait(2500).await;
    let during = std::fs::read(&path).unwrap_or_default();
    let stopped = recorder.stop().await.unwrap();
    assert!(during.len() > 44_100, "{} bytes before stop", during.len());
    assert_eq!(&during[..4], b"RIFF");
    let declared = u32::from_le_bytes([during[40], during[41], during[42], during[43]]);
    assert!(declared > 0, "a killed app leaves a readable file");
    let data = std::fs::read(&path).unwrap();
    assert_eq!(&data[8..12], b"WAVE");
    assert_eq!(
        u32::from_le_bytes([data[40], data[41], data[42], data[43]]) as usize,
        data.len() - 44
    );
    assert!(stopped.duration_ms.unwrap() >= 1500, "{stopped:?}");
}

#[tokio::test]
#[ignore = "needs a microphone"]
async fn pause_leaves_its_time_out_of_the_take() {
    let recorder = Recorder::new();
    let path = scratch("paused.wav");
    recorder
        .start(&file(Encoder::Wav, &path), Heard::default().sink())
        .await
        .unwrap();
    wait(700).await;
    recorder.pause().unwrap();
    wait(2000).await;
    recorder.resume().unwrap();
    wait(700).await;
    let stopped = recorder.stop().await.unwrap();
    let duration = stopped.duration_ms.unwrap();
    assert!(duration > 800 && duration < 2300, "{stopped:?}");
}

#[tokio::test]
#[ignore = "needs a microphone"]
async fn a_listed_device_can_be_chosen() {
    let recorder = Recorder::new();
    let devices = recorder.list_input_devices().await.unwrap();
    let mut config = RecordConfig::default();
    config.device_id = Some(devices[0].id.clone());
    recorder
        .start(&config, Heard::default().sink())
        .await
        .unwrap();
    wait(1500).await;
    let stopped = recorder.stop().await.unwrap();
    assert!(stopped.duration_ms.unwrap() >= 700, "{stopped:?}");
}

#[tokio::test]
#[ignore = "needs a microphone"]
async fn a_bad_path_fails_at_start() {
    let recorder = Recorder::new();
    let path = PathBuf::from("/nsh-microphone-missing/dir/take.wav");
    let error = recorder
        .start(&file(Encoder::Wav, &path), Heard::default().sink())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Backend);
    assert_eq!(recorder.state(), RecordingState::Idle);
}

#[tokio::test]
#[ignore = "needs a microphone"]
async fn every_supported_encoder_writes_its_container() {
    let recorder = Recorder::new();
    let encoders = [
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
    let mut written = Vec::new();
    for encoder in encoders {
        if !recorder.is_encoder_supported(encoder).await.unwrap() {
            continue;
        }
        let path = scratch(&format!("take-{}", encoder.name()));
        recorder
            .start(&file(encoder, &path), Heard::default().sink())
            .await
            .unwrap_or_else(|error| panic!("{}: {error:?}", encoder.name()));
        wait(1000).await;
        let stopped = recorder
            .stop()
            .await
            .unwrap_or_else(|error| panic!("{}: {error:?}", encoder.name()));
        let data = std::fs::read(&path).unwrap();
        assert!(data.len() > 200, "{}: {} bytes", encoder.name(), data.len());
        assert!(
            stopped.duration_ms.unwrap() >= 400,
            "{}: {stopped:?}",
            encoder.name()
        );
        written.push(encoder.name());
    }
    println!("encoders written: {written:?}");
    let required: &[&str] = if cfg!(target_vendor = "apple") {
        &[
            "aacLc",
            "aacEld",
            "aacHe",
            "flac",
            "opus",
            "pcm16bits",
            "wav",
        ]
    } else if cfg!(all(target_os = "linux", not(feature = "gstreamer"))) {
        &["pcm16bits", "wav"]
    } else {
        &["aacLc", "flac", "opus", "pcm16bits", "vorbis", "wav"]
    };
    for name in required {
        assert!(written.contains(name), "{name} is missing from {written:?}");
    }
}

#[tokio::test]
#[ignore = "needs a microphone"]
async fn a_changed_input_device_keeps_recording() {
    let Ok(other) = std::env::var("MICROPHONE_SWITCH_TO") else {
        return;
    };
    let recorder = Recorder::new();
    let heard = Heard::default();
    recorder
        .start(&RecordConfig::default(), heard.sink())
        .await
        .unwrap();
    wait(1000).await;
    let switched = std::process::Command::new("SwitchAudioSource")
        .args(["-t", "input", "-s", &other])
        .status()
        .unwrap();
    assert!(switched.success());
    wait(2000).await;
    let before = heard.read().1;
    wait(1000).await;
    let after = heard.read().1;
    recorder.cancel().await.unwrap();
    assert!(after > before + 22_050, "{before} then {after}");
}
