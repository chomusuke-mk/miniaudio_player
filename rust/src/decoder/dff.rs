//! Direct Stream Digital Interchange File Format (`.dff` / Philips DSDIFF v1.5) decoder.
//!
//! Parses uncompressed `FRM8`/`DSD ` containers and decimates byte-interleaved MSB-first 1-bit
//! PDM audio to `f32` PCM via the shared Kaiser-windowed FIR decimator in [`super::dsf`].

use std::io::{Seek, SeekFrom};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::io::MediaSource;

use super::dsf::{select_pcm_sample_rate, DsdFirDecimator, DSF_SILENCE_BYTE};

/// Planar bytes per channel processed per DSDIFF decode step (divisible by DSD64..DSD1024 ratios).
const DFF_BLOCK_BYTES_PER_CH: usize = 4096;

/// Parsed layout parameters extracted from a Philips DSDIFF v1.5 container.
struct DffHeader {
    /// Number of interleaved audio channels (`1..=8`).
    channels: u32,
    /// Native 1-bit DSD sampling rate in Hz (for example `2_822_400`).
    raw_sample_rate: u32,
    /// Target decimated PCM output sample rate in Hz (`44_100`, `48_000`, or `88_200`).
    pcm_sample_rate: u32,
    /// Integer PDM-to-PCM decimation ratio (`raw_sample_rate / pcm_sample_rate`).
    decimation_factor: usize,
    /// Byte offset where the `DSD ` sound data payload begins.
    data_start: u64,
    /// Exclusive byte offset where usable interleaved DSD frames end.
    data_end: u64,
    /// Total number of decimated PCM frames per channel.
    total_pcm_samples_per_channel: u64,
    /// Total stream duration in milliseconds if computable.
    duration_ms: Option<u64>,
}

/// Result of attempting to parse a DSDIFF `FRM8` header from a media source.
enum ParseOutcome {
    /// Valid uncompressed DSDIFF header located.
    Parsed(DffHeader),
    /// Source is not a DSDIFF container.
    NotMatched,
}

impl DffHeader {
    /// Parses `FRM8`/`DSD `, `PROP` (`SND `), and sound data `DSD ` chunks starting at offset `0`.
    ///
    /// Returns [`SymphoniaError::Unsupported`] for compressed `DST ` DSDIFF streams so callers
    /// surface a clear diagnostic instead of falling back to an unrelated demuxer.
    fn parse(source: &mut dyn MediaSource) -> Result<ParseOutcome, SymphoniaError> {
        if !source.is_seekable() || source.seek(SeekFrom::Start(0)).is_err() {
            return Ok(ParseOutcome::NotMatched);
        }

        let mut frm8 = [0u8; 16];
        if source.read_exact(&mut frm8).is_err() {
            return Ok(ParseOutcome::NotMatched);
        }
        if &frm8[0..4] != b"FRM8" || &frm8[12..16] != b"DSD " {
            return Ok(ParseOutcome::NotMatched);
        }

        let form_size = u64::from_be_bytes(frm8[4..12].try_into().unwrap_or([0; 8]));
        let stream_len = source.byte_len();
        let form_end = if form_size >= 4 {
            let declared_end = 12u64.saturating_add(form_size);
            stream_len.map_or(declared_end, |len| declared_end.min(len))
        } else if let Some(len) = stream_len {
            len
        } else {
            return Ok(ParseOutcome::NotMatched);
        };

        let mut channels: Option<u32> = None;
        let mut raw_sample_rate: Option<u32> = None;
        let mut compression: Option<[u8; 4]> = None;
        let mut data_bounds: Option<(u64, u64)> = None;

        let mut pos = 16u64;
        while pos.saturating_add(12) <= form_end {
            source
                .seek(SeekFrom::Start(pos))
                .map_err(SymphoniaError::IoError)?;
            let mut hdr = [0u8; 12];
            if source.read_exact(&mut hdr).is_err() {
                break;
            }
            let id: [u8; 4] = [hdr[0], hdr[1], hdr[2], hdr[3]];
            let chunk_size = u64::from_be_bytes(hdr[4..12].try_into().unwrap_or([0; 8]));
            let payload_start = pos.saturating_add(12);
            let padded_size = chunk_size.saturating_add(chunk_size & 1);
            let next_pos = payload_start.saturating_add(padded_size);

            if &id == b"PROP" {
                Self::parse_prop_chunk(
                    source,
                    payload_start,
                    payload_start.saturating_add(chunk_size).min(form_end),
                    &mut raw_sample_rate,
                    &mut channels,
                    &mut compression,
                )?;
            } else if &id == b"DSD " {
                let data_end = payload_start.saturating_add(chunk_size).min(form_end);
                data_bounds = Some((payload_start, data_end));
            } else if &id == b"DST " {
                return Err(SymphoniaError::Unsupported(
                    "compressed DST DSDIFF is not supported",
                ));
            }

            if raw_sample_rate.is_some() && channels.is_some() && data_bounds.is_some() {
                break;
            }
            if next_pos <= pos {
                break;
            }
            pos = next_pos;
        }

        if let Some(cmpr) = compression {
            if &cmpr == b"DST " {
                return Err(SymphoniaError::Unsupported(
                    "compressed DST DSDIFF is not supported",
                ));
            }
            if &cmpr != b"DSD " {
                return Err(SymphoniaError::Unsupported(
                    "unsupported DSDIFF compression type",
                ));
            }
        }

        let (Some(ch), Some(raw_sr), Some((data_start, raw_data_end))) =
            (channels, raw_sample_rate, data_bounds)
        else {
            return Ok(ParseOutcome::NotMatched);
        };

        if ch == 0 || ch > 8 || raw_sr == 0 || raw_data_end <= data_start {
            return Ok(ParseOutcome::NotMatched);
        }

        let total_dsd_bytes_per_channel = (raw_data_end - data_start) / ch as u64;
        if total_dsd_bytes_per_channel == 0 {
            return Ok(ParseOutcome::NotMatched);
        }
        let data_end = data_start + total_dsd_bytes_per_channel * ch as u64;

        let pcm_sample_rate = select_pcm_sample_rate(raw_sr);
        let decimation_factor = (raw_sr / pcm_sample_rate).max(1) as usize;
        let total_dsd_bits_per_channel = total_dsd_bytes_per_channel as u128 * 8;
        let total_pcm_samples_per_channel =
            (total_dsd_bits_per_channel / decimation_factor as u128) as u64;
        let duration_ms = Some(((total_dsd_bits_per_channel * 1000) / raw_sr as u128) as u64);

        Ok(ParseOutcome::Parsed(Self {
            channels: ch,
            raw_sample_rate: raw_sr,
            pcm_sample_rate,
            decimation_factor,
            data_start,
            data_end,
            total_pcm_samples_per_channel,
            duration_ms,
        }))
    }

    /// Walks sub-chunks within a `PROP` (`SND `) container chunk.
    fn parse_prop_chunk(
        source: &mut dyn MediaSource,
        payload_start: u64,
        prop_end: u64,
        raw_sample_rate: &mut Option<u32>,
        channels: &mut Option<u32>,
        compression: &mut Option<[u8; 4]>,
    ) -> Result<(), SymphoniaError> {
        if payload_start.saturating_add(4) > prop_end {
            return Ok(());
        }
        source
            .seek(SeekFrom::Start(payload_start))
            .map_err(SymphoniaError::IoError)?;
        let mut prop_type = [0u8; 4];
        if source.read_exact(&mut prop_type).is_err() || &prop_type != b"SND " {
            return Ok(());
        }

        let mut sub_pos = payload_start.saturating_add(4);
        while sub_pos.saturating_add(12) <= prop_end {
            source
                .seek(SeekFrom::Start(sub_pos))
                .map_err(SymphoniaError::IoError)?;
            let mut sh = [0u8; 12];
            if source.read_exact(&mut sh).is_err() {
                break;
            }
            let sid = [sh[0], sh[1], sh[2], sh[3]];
            let ssize = u64::from_be_bytes(sh[4..12].try_into().unwrap_or([0; 8]));
            let spayload = sub_pos.saturating_add(12);
            let snext = spayload.saturating_add(ssize.saturating_add(ssize & 1));

            match &sid {
                b"FS  " if ssize >= 4 && spayload.saturating_add(4) <= prop_end => {
                    let mut buf = [0u8; 4];
                    if source.read_exact(&mut buf).is_ok() {
                        *raw_sample_rate = Some(u32::from_be_bytes(buf));
                    }
                }
                b"CHNL" if ssize >= 2 && spayload.saturating_add(2) <= prop_end => {
                    let mut buf = [0u8; 2];
                    if source.read_exact(&mut buf).is_ok() {
                        *channels = Some(u16::from_be_bytes(buf) as u32);
                    }
                }
                b"CMPR" if ssize >= 4 && spayload.saturating_add(4) <= prop_end => {
                    let mut buf = [0u8; 4];
                    if source.read_exact(&mut buf).is_ok() {
                        if &buf == b"DST " {
                            return Err(SymphoniaError::Unsupported(
                                "compressed DST DSDIFF is not supported",
                            ));
                        }
                        *compression = Some(buf);
                    }
                }
                _ => {}
            }

            if snext <= sub_pos {
                break;
            }
            sub_pos = snext;
        }
        Ok(())
    }
}

/// Result of probing a media source for Philips DSDIFF (`.dff`) audio container format.
pub enum DffProbe {
    /// Source matched uncompressed DSDIFF and initialized a [`DffReader`].
    Matched(Box<DffReader>),
    /// Source did not match DSDIFF format; stream was rewound and returned.
    NotMatched(Box<dyn MediaSource>),
}

/// Decoder reader parsing and decimating uncompressed DSDIFF (`.dff`) 1-bit PDM streams to PCM.
pub struct DffReader {
    /// Underlying seekable DSDIFF media source.
    source: Box<dyn MediaSource>,
    /// Decimated PCM output sample rate in Hz.
    sample_rate: u32,
    /// Native 1-bit DSD sampling rate in Hz.
    raw_sample_rate: u32,
    /// Number of audio channels.
    channels: u32,
    /// Byte offset where the `DSD ` sound payload begins.
    data_start: u64,
    /// Exclusive byte offset where usable interleaved DSD bytes end.
    data_end: u64,
    /// Expected stream byte cursor before the next block read.
    expected_byte_pos: u64,
    /// Total decimated PCM frames per channel in the stream.
    total_samples_per_channel: u64,
    /// Current decimated PCM frame cursor per channel.
    current_sample_pos: u64,
    /// PDM-to-PCM decimation ratio.
    decimation_factor: usize,
    /// Total stream duration in milliseconds if known.
    duration_ms: Option<u64>,
    /// Reusable buffer storing byte-interleaved MSB-first DSD input bytes.
    interleaved_buffer: Vec<u8>,
    /// Reusable buffer storing deinterleaved LSB-first planar DSD blocks for [`DsdFirDecimator`].
    planar_buffer: Vec<u8>,
    /// Shared Kaiser-windowed FIR decimator converting 1-bit PDM blocks to `f32` PCM.
    decimator: DsdFirDecimator,
}

impl DffReader {
    /// Attempts to parse a Philips DSDIFF container from `source` and initialize a [`DffReader`].
    ///
    /// # Errors
    ///
    /// Returns [`SymphoniaError::Unsupported`] for compressed `DST ` DSDIFF files or unsupported
    /// DSDIFF compression IDs; non-DSDIFF streams return [`DffProbe::NotMatched`] rewound to `0`.
    pub fn try_new(mut source: Box<dyn MediaSource>) -> Result<DffProbe, SymphoniaError> {
        let hdr = match DffHeader::parse(&mut *source)? {
            ParseOutcome::Parsed(hdr) => hdr,
            ParseOutcome::NotMatched => {
                let _ = source.seek(SeekFrom::Start(0));
                return Ok(DffProbe::NotMatched(source));
            }
        };

        let total_block_bytes = DFF_BLOCK_BYTES_PER_CH * hdr.channels as usize;
        let decimator = DsdFirDecimator::new(hdr.decimation_factor, hdr.channels as usize);

        crate::map_log!(
            3,
            "[DFF] Opened stream: raw_sr={}Hz, pcm_sr={}Hz, ch={}, decimation={}x, dur_ms={:?}",
            hdr.raw_sample_rate,
            hdr.pcm_sample_rate,
            hdr.channels,
            hdr.decimation_factor,
            hdr.duration_ms
        );

        Ok(DffProbe::Matched(Box::new(Self {
            source,
            sample_rate: hdr.pcm_sample_rate,
            raw_sample_rate: hdr.raw_sample_rate,
            channels: hdr.channels,
            data_start: hdr.data_start,
            data_end: hdr.data_end,
            expected_byte_pos: hdr.data_start,
            total_samples_per_channel: hdr.total_pcm_samples_per_channel,
            current_sample_pos: 0,
            decimation_factor: hdr.decimation_factor,
            duration_ms: hdr.duration_ms,
            interleaved_buffer: vec![0u8; total_block_bytes],
            planar_buffer: vec![DSF_SILENCE_BYTE; total_block_bytes],
            decimator,
        })))
    }

    /// Returns the raw 1-bit DSD sampling rate (e.g., `2_822_400` Hz for DSD64).
    #[inline]
    pub fn raw_sample_rate(&self) -> u32 {
        self.raw_sample_rate
    }

    /// Returns the decimated output PCM sample rate in Hz.
    #[inline]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Returns the number of audio channels.
    #[inline]
    pub fn channels(&self) -> u32 {
        self.channels
    }

    /// Returns the native DSD bit depth per sample (`1`).
    #[inline]
    pub fn bits_per_sample(&self) -> u32 {
        1
    }

    /// Returns total stream duration in milliseconds if known.
    #[inline]
    pub fn duration_ms(&self) -> Option<u64> {
        self.duration_ms
    }

    /// Seeks to `position_ms` in milliseconds on an interleaved per-channel DSD byte boundary.
    ///
    /// # Errors
    ///
    /// Returns [`SymphoniaError::IoError`] if seeking the underlying source fails.
    pub fn seek_ms(&mut self, position_ms: u64) -> Result<(), SymphoniaError> {
        let target_frame = ((position_ms as f64 / 1000.0) * self.sample_rate as f64) as u64;
        let clamped_frame = target_frame.min(self.total_samples_per_channel);
        let raw_dsd_byte_per_ch = (clamped_frame * self.decimation_factor as u64) / 8;
        let target_pos =
            (self.data_start + raw_dsd_byte_per_ch * self.channels as u64).min(self.data_end);

        self.source.seek(SeekFrom::Start(target_pos)).map_err(|e| {
            crate::map_log!(
                1,
                "[DFF] Seek to {}ms (byte {}) failed: {}",
                position_ms,
                target_pos,
                e
            );
            SymphoniaError::IoError(e)
        })?;

        self.expected_byte_pos = target_pos;
        self.current_sample_pos = (raw_dsd_byte_per_ch * 8) / self.decimation_factor as u64;
        self.decimator.reset();
        crate::map_log!(
            4,
            "[DFF] Seek to {}ms -> byte={}, sample_pos={}",
            position_ms,
            target_pos,
            self.current_sample_pos
        );
        Ok(())
    }

    /// Decodes and decimates the next block of DSDIFF frames into `out_pcm` after clearing it.
    ///
    /// # Errors
    ///
    /// Returns [`SymphoniaError::IoError`] on non-EOF stream seek or read failures.
    pub fn decode_next_frame(&mut self, out_pcm: &mut Vec<f32>) -> Result<bool, SymphoniaError> {
        out_pcm.clear();
        self.decode_next_frame_append(out_pcm)
    }

    /// Decodes and decimates the next block of DSDIFF frames, appending interleaved `f32` PCM
    /// samples directly to `out_pcm`.
    ///
    /// # Errors
    ///
    /// Returns [`SymphoniaError::IoError`] on non-EOF stream seek or read failures.
    pub fn decode_next_frame_append(
        &mut self,
        out_pcm: &mut Vec<f32>,
    ) -> Result<bool, SymphoniaError> {
        if self.current_sample_pos >= self.total_samples_per_channel {
            return Ok(false);
        }

        let cur_pos = self
            .source
            .seek(SeekFrom::Start(self.expected_byte_pos))
            .map_err(|e| {
                crate::map_log!(
                    1,
                    "[DFF] Seek to expected byte {} failed: {}",
                    self.expected_byte_pos,
                    e
                );
                SymphoniaError::IoError(e)
            })?;
        if cur_pos >= self.data_end {
            return Ok(false);
        }

        let ch = self.channels as usize;
        let remaining_bytes = (self.data_end - cur_pos) as usize;
        let to_read = (remaining_bytes.min(self.interleaved_buffer.len()) / ch) * ch;
        if to_read == 0 {
            return Ok(false);
        }

        match super::read_exact_resilient(&mut *self.source, &mut self.interleaved_buffer[..to_read])
        {
            Ok(()) => {
                self.expected_byte_pos = cur_pos + to_read as u64;
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
            Err(e) => {
                crate::map_log!(1, "[DFF] Block read error at byte {}: {}", cur_pos, e);
                let _ = self.source.seek(SeekFrom::Start(self.expected_byte_pos));
                return Err(SymphoniaError::IoError(e));
            }
        }

        let bytes_per_ch_read = to_read / ch;
        if bytes_per_ch_read < DFF_BLOCK_BYTES_PER_CH {
            self.planar_buffer.fill(DSF_SILENCE_BYTE);
        }
        // Deinterleave byte-interleaved MSB-first DFF into planar LSB-first blocks for DsdFirDecimator.
        for i in 0..bytes_per_ch_read {
            let src_base = i * ch;
            for c in 0..ch {
                self.planar_buffer[c * DFF_BLOCK_BYTES_PER_CH + i] =
                    self.interleaved_buffer[src_base + c].reverse_bits();
            }
        }

        let base_out = out_pcm.len();
        let produced = self.decimator.process_block(
            &self.planar_buffer,
            ch,
            DFF_BLOCK_BYTES_PER_CH,
            out_pcm,
        );
        let remaining_frames = self
            .total_samples_per_channel
            .saturating_sub(self.current_sample_pos) as usize;
        let valid_frames = produced.min(remaining_frames);
        if valid_frames == 0 {
            out_pcm.truncate(base_out);
            return Ok(false);
        }
        out_pcm.truncate(base_out + valid_frames * ch);
        self.current_sample_pos += valid_frames as u64;
        Ok(true)
    }
}
