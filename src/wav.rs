pub(crate) const HEADER: usize = 44;

pub(crate) fn header(rate: u32, channels: u16, data_len: u32) -> [u8; HEADER] {
    let align = channels.saturating_mul(2);
    let byte_rate = rate.saturating_mul(u32::from(align));
    let riff_len = data_len.saturating_add(36);
    let parts: [&[u8]; 13] = [
        b"RIFF",
        &riff_len.to_le_bytes(),
        b"WAVE",
        b"fmt ",
        &16u32.to_le_bytes(),
        &1u16.to_le_bytes(),
        &channels.to_le_bytes(),
        &rate.to_le_bytes(),
        &byte_rate.to_le_bytes(),
        &align.to_le_bytes(),
        &16u16.to_le_bytes(),
        b"data",
        &data_len.to_le_bytes(),
    ];
    let mut header = [0; HEADER];
    let mut at = 0;
    for part in parts {
        header[at..at + part.len()].copy_from_slice(part);
        at += part.len();
    }
    header
}

#[cfg(any(
    target_vendor = "apple",
    target_os = "android",
    target_os = "linux",
    target_os = "windows"
))]
pub(crate) use file::WavFile;

#[cfg(any(
    target_vendor = "apple",
    target_os = "android",
    target_os = "linux",
    target_os = "windows"
))]
mod file {
    use std::{
        fs::File,
        io::{Seek, SeekFrom, Write},
        path::Path,
    };

    use super::{HEADER, header};
    use crate::{
        error::{ErrorKind, RecorderError},
        take::Encode,
    };

    const MOST_DATA: u64 = u32::MAX as u64 - HEADER as u64;

    pub(crate) struct WavFile {
        file: File,
        rate: u32,
        channels: u16,
        written: u64,
        declared: u64,
    }

    impl WavFile {
        pub(crate) fn create(path: &Path, rate: u32, channels: u16) -> Result<Self, RecorderError> {
            let mut file = File::create(path).map_err(RecorderError::from_io)?;
            file.write_all(&header(rate, channels, 0))
                .map_err(RecorderError::from_io)?;
            Ok(Self {
                file,
                rate,
                channels,
                written: 0,
                declared: 0,
            })
        }

        fn declare(&mut self) -> Result<(), RecorderError> {
            let length = u32::try_from(self.written).unwrap_or(u32::MAX);
            self.file
                .seek(SeekFrom::Start(0))
                .and_then(|_| {
                    self.file
                        .write_all(&header(self.rate, self.channels, length))
                })
                .and_then(|()| self.file.seek(SeekFrom::End(0)))
                .map_err(RecorderError::from_io)?;
            self.declared = self.written;
            Ok(())
        }
    }

    impl Encode for WavFile {
        fn write(&mut self, samples: &[i16]) -> Result<(), RecorderError> {
            let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
            if self.written + data.len() as u64 > MOST_DATA {
                return Err(RecorderError::new(ErrorKind::Backend));
            }
            self.file.write_all(&data).map_err(RecorderError::from_io)?;
            self.written += data.len() as u64;
            let half_second = u64::from(self.rate) * u64::from(self.channels);
            if self.written - self.declared >= half_second {
                self.declare()?;
            }
            Ok(())
        }

        fn finish(mut self: Box<Self>) -> Result<(), RecorderError> {
            self.declare()?;
            self.file.sync_all().map_err(RecorderError::from_io)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_declares_the_format_and_length() {
        let header = header(16_000, 2, 64_000);
        assert_eq!(&header[..4], b"RIFF");
        assert_eq!(&header[4..8], 64_036u32.to_le_bytes());
        assert_eq!(&header[22..24], 2u16.to_le_bytes());
        assert_eq!(&header[24..28], 16_000u32.to_le_bytes());
        assert_eq!(&header[28..32], 64_000u32.to_le_bytes());
        assert_eq!(&header[40..], 64_000u32.to_le_bytes());
    }
}
