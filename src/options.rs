#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Encoder {
    AacLc,
    AacEld,
    AacHe,
    AmrNb,
    AmrWb,
    Flac,
    Opus,
    Pcm16bits,
    Vorbis,
    Wav,
}

impl Encoder {
    pub fn name(self) -> &'static str {
        match self {
            Encoder::AacLc => "aacLc",
            Encoder::AacEld => "aacEld",
            Encoder::AacHe => "aacHe",
            Encoder::AmrNb => "amrNb",
            Encoder::AmrWb => "amrWb",
            Encoder::Flac => "flac",
            Encoder::Opus => "opus",
            Encoder::Pcm16bits => "pcm16bits",
            Encoder::Vorbis => "vorbis",
            Encoder::Wav => "wav",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Output {
    File {
        path: String,
    },
    #[default]
    Stream,
}

#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub bit_rate: u32,
    pub encoder: Encoder,
    pub output: Output,
    pub device_id: Option<String>,
    pub background: bool,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            sample_rate: 44_100,
            channels: 1,
            bit_rate: 128_000,
            encoder: Encoder::AacLc,
            output: Output::Stream,
            device_id: None,
            background: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PermissionState {
    Granted,
    Denied,
    Undetermined,
}

impl PermissionState {
    pub fn name(self) -> &'static str {
        match self {
            PermissionState::Granted => "granted",
            PermissionState::Denied => "denied",
            PermissionState::Undetermined => "undetermined",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InputDevice {
    pub id: String,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Amplitude {
    pub average: f32,
    pub peak: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StoppedRecording {
    pub path: Option<String>,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioChunk {
    pub data: Vec<i16>,
    pub sample_rate: u32,
    pub channels: u16,
}
