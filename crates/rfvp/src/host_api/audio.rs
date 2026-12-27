use super::error::RfvpResult;
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use crate::subsystem::resources::vfs::ReadSeek;
// `std` is the crate's own shim in `no_std` builds.
use std::io::{Read, Seek, SeekFrom};
use std::sync::Mutex;

/// A shared sound byte source. File-backed consumers use `read_at`; live PCM
/// consumers read sequentially without seeking. Clones share one cursor.
#[derive(Clone)]
pub struct AudioByteStream(Arc<Mutex<Box<dyn ReadSeek + Send + Sync>>>);

impl AudioByteStream {
    pub fn new(stream: Box<dyn ReadSeek + Send + Sync>) -> Self {
        Self(Arc::new(Mutex::new(stream)))
    }

    /// Access a forward-only live source without the seek performed by `read_at`.
    #[cfg(not(feature = "no_std"))]
    pub(crate) fn with_reader<R>(
        &self,
        f: impl FnOnce(&mut dyn ReadSeek) -> std::io::Result<R>,
    ) -> std::io::Result<R> {
        let mut stream = self.0.lock().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::Other, "audio stream lock poisoned")
        })?;
        f(&mut **stream)
    }

    /// Read up to `buf.len()` bytes at `offset`; fewer only at the end.
    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> RfvpResult<usize> {
        let mut stream = self
            .0
            .lock()
            .map_err(|_| super::error::RfvpError::Backend)?;
        stream
            .seek(SeekFrom::Start(offset))
            .map_err(|_| super::error::RfvpError::Io)?;
        let mut filled = 0;
        while filled < buf.len() {
            match stream.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(_) => return Err(super::error::RfvpError::Io),
            }
        }
        Ok(filled)
    }

    /// The whole sound, for a host that cannot stream it.
    pub fn read_all(&self) -> RfvpResult<Vec<u8>> {
        let mut out = Vec::new();
        let mut chunk = alloc::vec![0u8; 64 * 1024];
        loop {
            let n = self.read_at(out.len() as u64, &mut chunk)?;
            out.extend_from_slice(&chunk[..n]);
            if n < chunk.len() {
                return Ok(out);
            }
        }
    }
}

impl fmt::Debug for AudioByteStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AudioByteStream")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AudioStreamId(pub u32);

pub const BGM_LOGICAL_SLOT_COUNT: usize = 256;
pub const SE_LOGICAL_SLOT_COUNT: usize = 256;
pub const SE_STREAM_ID_BASE: u32 = 0x1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSlotKind {
    Bgm,
    Se,
}

impl AudioStreamId {
    pub const fn bgm(slot: usize) -> Self {
        Self(slot as u32)
    }

    pub const fn se(slot: usize) -> Self {
        Self(SE_STREAM_ID_BASE + slot as u32)
    }

    /// The soundtrack of the movie playing, if any.
    pub const MOVIE: Self = Self(0x2000);

    pub const fn slot_kind(self) -> Option<AudioSlotKind> {
        if self.0 < BGM_LOGICAL_SLOT_COUNT as u32 {
            Some(AudioSlotKind::Bgm)
        } else if self.0 >= SE_STREAM_ID_BASE
            && self.0 < SE_STREAM_ID_BASE + SE_LOGICAL_SLOT_COUNT as u32
        {
            Some(AudioSlotKind::Se)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSampleFormat {
    I16,
    F32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodedAudioKind {
    Unknown,
    Wav,
    Ogg,
    Mp3,
    Flac,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioStreamDesc {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: AudioSampleFormat,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioParams {
    /// Linear gain: 0 is silent, 1 is the sound as recorded.
    pub volume: f32,
    /// -1 is the left speaker only, 0 the center, 1 the right speaker only.
    pub pan: f32,
    pub repeat: bool,
}

impl Default for AudioParams {
    fn default() -> Self {
        Self {
            volume: 1.0,
            pan: 0.0,
            repeat: false,
        }
    }
}

pub trait RfvpAudio {
    /// Release session streams when the host closes the core.
    fn shutdown(&mut self) {}

    fn load_encoded(
        &mut self,
        id: AudioStreamId,
        kind: EncodedAudioKind,
        bytes: &[u8],
    ) -> RfvpResult<()>;

    /// Load a sound that is read as it plays. Hosts that cannot stream leave this out, and the
    /// core reads the sound whole and calls `load_encoded` instead.
    fn load_stream(
        &mut self,
        _id: AudioStreamId,
        _kind: EncodedAudioKind,
        _stream: AudioByteStream,
    ) -> RfvpResult<()> {
        Err(super::error::RfvpError::Unsupported)
    }

    fn create_stream(&mut self, id: AudioStreamId, desc: AudioStreamDesc) -> RfvpResult<()>;

    fn submit_i16(&mut self, id: AudioStreamId, samples: &[i16]) -> RfvpResult<()>;

    fn submit_f32(&mut self, id: AudioStreamId, samples: &[f32]) -> RfvpResult<()>;

    fn play(&mut self, id: AudioStreamId, params: AudioParams, fade_in_ms: u32) -> RfvpResult<()>;

    fn stop(&mut self, id: AudioStreamId, fade_ms: u32) -> RfvpResult<()>;

    fn pause(&mut self, id: AudioStreamId) -> RfvpResult<()>;

    fn resume(&mut self, id: AudioStreamId) -> RfvpResult<()>;

    fn set_params(&mut self, id: AudioStreamId, params: AudioParams) -> RfvpResult<()>;

    fn set_master_volume(&mut self, volume: f32) -> RfvpResult<()>;

    fn destroy_stream(&mut self, id: AudioStreamId);

    fn tick(&mut self, delta_us: u64) -> RfvpResult<()>;
}

/// Drive the engine mixer directly from a host. Playback advances when the
/// host pulls samples with mix_next, independently of the VM clock.
impl<B: SoftAudioVorbis> RfvpAudio for SoftAudioMixer<B> {
    fn shutdown(&mut self) {
        SoftAudioMixer::shutdown(self)
    }
    fn tick(&mut self, _delta_us: u64) -> RfvpResult<()> {
        Ok(())
    }
    fn load_encoded(
        &mut self,
        id: AudioStreamId,
        kind: EncodedAudioKind,
        bytes: &[u8],
    ) -> RfvpResult<()> {
        SoftAudioMixer::load_encoded(self, id, kind, bytes)
    }
    fn load_stream(
        &mut self,
        id: AudioStreamId,
        kind: EncodedAudioKind,
        stream: AudioByteStream,
    ) -> RfvpResult<()> {
        SoftAudioMixer::load_stream(self, id, kind, stream)
    }
    fn create_stream(&mut self, id: AudioStreamId, desc: AudioStreamDesc) -> RfvpResult<()> {
        SoftAudioMixer::create_stream(self, id, desc)
    }
    fn submit_i16(&mut self, id: AudioStreamId, samples: &[i16]) -> RfvpResult<()> {
        SoftAudioMixer::submit_i16(self, id, samples)
    }
    fn submit_f32(&mut self, id: AudioStreamId, samples: &[f32]) -> RfvpResult<()> {
        SoftAudioMixer::submit_f32(self, id, samples)
    }
    fn play(&mut self, id: AudioStreamId, params: AudioParams, fade_in_ms: u32) -> RfvpResult<()> {
        SoftAudioMixer::play(self, id, params, fade_in_ms)
    }
    fn stop(&mut self, id: AudioStreamId, fade_ms: u32) -> RfvpResult<()> {
        SoftAudioMixer::stop(self, id, fade_ms)
    }
    fn pause(&mut self, id: AudioStreamId) -> RfvpResult<()> {
        SoftAudioMixer::pause(self, id)
    }
    fn resume(&mut self, id: AudioStreamId) -> RfvpResult<()> {
        SoftAudioMixer::resume(self, id)
    }
    fn set_params(&mut self, id: AudioStreamId, params: AudioParams) -> RfvpResult<()> {
        SoftAudioMixer::set_params(self, id, params)
    }
    fn set_master_volume(&mut self, volume: f32) -> RfvpResult<()> {
        SoftAudioMixer::set_master_volume(self, volume)
    }
    fn destroy_stream(&mut self, id: AudioStreamId) {
        SoftAudioMixer::destroy_stream(self, id)
    }
}

pub trait SoftAudioVorbis {
    type Decoder;

    fn open(&mut self, bytes: &[u8]) -> RfvpResult<(Self::Decoder, AudioStreamDesc)>;

    /// Open a sound read from `stream` as it decodes (see [`AudioByteStream`]).
    fn open_stream(
        &mut self,
        _stream: AudioByteStream,
    ) -> RfvpResult<(Self::Decoder, AudioStreamDesc)> {
        Err(super::error::RfvpError::Unsupported)
    }

    fn decode_interleaved_i16(
        &mut self,
        decoder: &mut Self::Decoder,
        out_samples: &mut [i16],
    ) -> RfvpResult<usize>;

    fn seek_start(&mut self, decoder: &mut Self::Decoder) -> RfvpResult<()>;

    fn close(&mut self, decoder: Self::Decoder);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoftAudioConfig {
    pub output_sample_rate: u32,
    pub mix_frames: usize,
    pub max_active_bgm: usize,
    pub max_active_se: usize,
    pub max_active_total: usize,
}

impl Default for SoftAudioConfig {
    fn default() -> Self {
        Self {
            output_sample_rate: 48_000,
            mix_frames: 1024,
            max_active_bgm: 2,
            max_active_se: 16,
            max_active_total: 24,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VoiceState {
    Playing,
    Paused,
    Stopping,
    Ended,
}

enum LoadedAudio {
    Pcm {
        desc: AudioStreamDesc,
        samples: Vec<i16>,
    },
    Ogg {
        desc: AudioStreamDesc,
        bytes: Vec<u8>,
    },
    OggStream {
        desc: AudioStreamDesc,
        stream: AudioByteStream,
    },
}

enum VoiceSource<D> {
    Pcm,
    Ogg {
        decoder: Option<D>,
        decoded: Vec<i16>,
    },
}

struct ActiveVoice<D> {
    id: AudioStreamId,
    kind: AudioSlotKind,
    desc: AudioStreamDesc,
    params: AudioParams,
    state: VoiceState,
    source: VoiceSource<D>,
    phase: u64,
    phase_step: u64,
    gain: f32,
    fade_start_gain: f32,
    fade_target_gain: f32,
    fade_total_frames: u64,
    fade_remaining_frames: u64,
}

pub struct SoftAudioMixer<B: SoftAudioVorbis> {
    backend: B,
    config: SoftAudioConfig,
    loaded: Vec<(AudioStreamId, LoadedAudio)>,
    voices: Vec<ActiveVoice<B::Decoder>>,
    master_volume: f32,
    accum: Vec<i32>,
    decode_scratch: Vec<i16>,
}

impl<B: SoftAudioVorbis> SoftAudioMixer<B> {
    pub fn new(backend: B, config: SoftAudioConfig) -> Self {
        Self {
            backend,
            config,
            loaded: Vec::new(),
            voices: Vec::new(),
            master_volume: 1.0,
            accum: Vec::new(),
            decode_scratch: Vec::new(),
        }
    }

    pub const fn config(&self) -> SoftAudioConfig {
        self.config
    }

    pub fn load_encoded(
        &mut self,
        id: AudioStreamId,
        kind: EncodedAudioKind,
        bytes: &[u8],
    ) -> RfvpResult<()> {
        if is_ogg(kind, bytes) {
            let (decoder, desc) = self.backend.open(bytes)?;
            self.backend.close(decoder);
            self.replace_loaded(
                id,
                LoadedAudio::Ogg {
                    desc,
                    bytes: bytes.to_vec(),
                },
            );
            return Ok(());
        }

        let (desc, samples) = decode_wav_i16(kind, bytes)?;
        self.replace_loaded(id, LoadedAudio::Pcm { desc, samples });
        Ok(())
    }

    /// Load an Ogg Vorbis sound that is decoded from `stream` as it plays.
    pub fn load_stream(
        &mut self,
        id: AudioStreamId,
        _kind: EncodedAudioKind,
        stream: AudioByteStream,
    ) -> RfvpResult<()> {
        let (decoder, desc) = self.backend.open_stream(stream.clone())?;
        self.backend.close(decoder);
        self.replace_loaded(id, LoadedAudio::OggStream { desc, stream });
        Ok(())
    }

    pub fn create_stream(&mut self, id: AudioStreamId, desc: AudioStreamDesc) -> RfvpResult<()> {
        if desc.sample_rate == 0 || desc.channels == 0 || desc.channels > 2 {
            return Err(super::error::RfvpError::InvalidArgument);
        }
        self.replace_loaded(
            id,
            LoadedAudio::Pcm {
                desc,
                samples: Vec::new(),
            },
        );
        Ok(())
    }

    pub fn submit_i16(&mut self, id: AudioStreamId, samples: &[i16]) -> RfvpResult<()> {
        let Some((_, LoadedAudio::Pcm { desc, samples: dst })) =
            self.loaded.iter_mut().find(|(slot_id, _)| *slot_id == id)
        else {
            return Err(super::error::RfvpError::NotFound);
        };
        if usize::from(desc.channels) == 0 || samples.len() % usize::from(desc.channels) != 0 {
            return Err(super::error::RfvpError::InvalidArgument);
        }
        dst.extend_from_slice(samples);
        Ok(())
    }

    pub fn submit_f32(&mut self, id: AudioStreamId, samples: &[f32]) -> RfvpResult<()> {
        let mut converted = Vec::with_capacity(samples.len());
        for sample in samples {
            converted.push(float_to_i16(*sample));
        }
        self.submit_i16(id, &converted)
    }

    pub fn play(
        &mut self,
        id: AudioStreamId,
        params: AudioParams,
        fade_in_ms: u32,
    ) -> RfvpResult<()> {
        let kind = id
            .slot_kind()
            .ok_or(super::error::RfvpError::InvalidArgument)?;
        self.remove_voice(id);
        self.ensure_voice_capacity(kind)?;

        let loaded = self
            .loaded
            .iter()
            .find(|(slot_id, _)| *slot_id == id)
            .ok_or(super::error::RfvpError::NotFound)?;
        let (desc, source) = match &loaded.1 {
            LoadedAudio::Pcm { desc, samples } => {
                if samples.is_empty() {
                    return Err(super::error::RfvpError::InvalidData);
                }
                (*desc, VoiceSource::Pcm)
            }
            LoadedAudio::Ogg { .. } | LoadedAudio::OggStream { .. } => {
                let (desc, (decoder, open_desc)) = match &loaded.1 {
                    LoadedAudio::Ogg { desc, bytes } => (desc, self.backend.open(bytes)?),
                    LoadedAudio::OggStream { desc, stream } => {
                        (desc, self.backend.open_stream(stream.clone())?)
                    }
                    LoadedAudio::Pcm { .. } => unreachable!(),
                };
                if open_desc.sample_rate != desc.sample_rate || open_desc.channels != desc.channels
                {
                    self.backend.close(decoder);
                    return Err(super::error::RfvpError::InvalidData);
                }
                (
                    *desc,
                    VoiceSource::Ogg {
                        decoder: Some(decoder),
                        decoded: Vec::new(),
                    },
                )
            }
        };

        let fade_frames = frames_from_ms(fade_in_ms, self.config.output_sample_rate);
        self.voices.push(ActiveVoice {
            id,
            kind,
            desc,
            params,
            state: VoiceState::Playing,
            source,
            phase: 0,
            phase_step: phase_step(desc.sample_rate, self.config.output_sample_rate)?,
            gain: if fade_frames == 0 { 1.0 } else { 0.0 },
            fade_start_gain: 0.0,
            fade_target_gain: 1.0,
            fade_total_frames: fade_frames,
            fade_remaining_frames: fade_frames,
        });
        Ok(())
    }

    pub fn stop(&mut self, id: AudioStreamId, fade_ms: u32) -> RfvpResult<()> {
        let Some(index) = self.voice_index(id) else {
            return Ok(());
        };
        if fade_ms == 0 {
            self.remove_voice_at(index);
            return Ok(());
        }
        let frames = frames_from_ms(fade_ms, self.config.output_sample_rate);
        let voice = &mut self.voices[index];
        voice.state = VoiceState::Stopping;
        voice.fade_start_gain = voice.gain;
        voice.fade_target_gain = 0.0;
        voice.fade_total_frames = frames;
        voice.fade_remaining_frames = frames;
        Ok(())
    }

    pub fn pause(&mut self, id: AudioStreamId) -> RfvpResult<()> {
        if let Some(index) = self.voice_index(id) {
            if self.voices[index].state == VoiceState::Playing {
                self.voices[index].state = VoiceState::Paused;
            }
        }
        Ok(())
    }

    pub fn resume(&mut self, id: AudioStreamId) -> RfvpResult<()> {
        if let Some(index) = self.voice_index(id) {
            if self.voices[index].state == VoiceState::Paused {
                self.voices[index].state = VoiceState::Playing;
            }
        }
        Ok(())
    }

    pub fn set_params(&mut self, id: AudioStreamId, params: AudioParams) -> RfvpResult<()> {
        if let Some(index) = self.voice_index(id) {
            self.voices[index].params = params;
        }
        Ok(())
    }

    pub fn set_master_volume(&mut self, volume: f32) -> RfvpResult<()> {
        self.master_volume = volume.max(0.0);
        Ok(())
    }

    pub fn destroy_stream(&mut self, id: AudioStreamId) {
        self.remove_voice(id);
        if let Some(index) = self.loaded.iter().position(|(slot_id, _)| *slot_id == id) {
            self.loaded.swap_remove(index);
        }
    }

    pub fn mix_next(&mut self, out: &mut [i16]) -> RfvpResult<bool> {
        let frames = self.config.mix_frames;
        if out.len() != frames * 2 {
            return Err(super::error::RfvpError::InvalidArgument);
        }
        if self.accum.len() != out.len() {
            self.accum.resize(out.len(), 0);
        }
        self.accum.fill(0);

        let mut any_active = false;
        let mut index = 0usize;
        while index < self.voices.len() {
            match self.voices[index].state {
                VoiceState::Paused | VoiceState::Ended => {
                    index += 1;
                    continue;
                }
                VoiceState::Playing | VoiceState::Stopping => {}
            }
            any_active = true;
            self.mix_voice(index)?;
            if self.voices[index].state == VoiceState::Ended {
                self.remove_voice_at(index);
            } else {
                index += 1;
            }
        }

        for (dst, sample) in out.iter_mut().zip(self.accum.iter().copied()) {
            *dst = clamp_i32_to_i16(sample);
        }
        Ok(any_active)
    }

    pub fn shutdown(&mut self) {
        while !self.voices.is_empty() {
            self.remove_voice_at(self.voices.len() - 1);
        }
        self.loaded.clear();
    }

    fn mix_voice(&mut self, index: usize) -> RfvpResult<()> {
        let frames = self.config.mix_frames;
        for out_frame in 0..frames {
            if self.voices[index].state == VoiceState::Ended {
                break;
            }
            self.advance_fade(index);
            let src_frame = (self.voices[index].phase >> 32) as usize;
            let Some((left, right)) = self.read_voice_frame(index, src_frame)? else {
                break;
            };
            let (left_gain, right_gain) = channel_gains(
                self.voices[index].params.volume * self.voices[index].gain * self.master_volume,
                self.voices[index].params.pan,
            );
            self.accum[out_frame * 2] += (left as f32 * left_gain) as i32;
            self.accum[out_frame * 2 + 1] += (right as f32 * right_gain) as i32;
            self.voices[index].phase = self.voices[index]
                .phase
                .wrapping_add(self.voices[index].phase_step);
        }
        self.compact_voice(index);
        Ok(())
    }

    fn read_voice_frame(
        &mut self,
        index: usize,
        src_frame: usize,
    ) -> RfvpResult<Option<(i16, i16)>> {
        let channels = usize::from(self.voices[index].desc.channels);
        let repeat = self.voices[index].params.repeat;
        match &mut self.voices[index].source {
            VoiceSource::Pcm => {
                let samples = match self
                    .loaded
                    .iter()
                    .find(|(id, _)| *id == self.voices[index].id)
                {
                    Some((_, LoadedAudio::Pcm { samples, .. })) => samples,
                    _ => {
                        self.voices[index].state = VoiceState::Ended;
                        return Ok(None);
                    }
                };
                let source_frames = samples.len() / channels;
                if src_frame >= source_frames {
                    if repeat {
                        self.voices[index].phase = 0;
                        return self.read_voice_frame(index, 0);
                    }
                    self.voices[index].state = VoiceState::Ended;
                    return Ok(None);
                }
                let base = src_frame * channels;
                let left = samples[base];
                let right = if channels == 2 {
                    samples[base + 1]
                } else {
                    left
                };
                Ok(Some((left, right)))
            }
            VoiceSource::Ogg { decoder, decoded } => {
                while decoded.len() / channels <= src_frame {
                    let start = decoded.len();
                    let chunk_samples = self
                        .config
                        .mix_frames
                        .checked_mul(channels)
                        .ok_or(super::error::RfvpError::CapacityExceeded)?;
                    self.decode_scratch.resize(chunk_samples, 0);
                    let count = self.backend.decode_interleaved_i16(
                        decoder
                            .as_mut()
                            .ok_or(super::error::RfvpError::InvalidData)?,
                        &mut self.decode_scratch,
                    )?;
                    if count == 0 {
                        if repeat {
                            self.backend.seek_start(
                                decoder
                                    .as_mut()
                                    .ok_or(super::error::RfvpError::InvalidData)?,
                            )?;
                            continue;
                        }
                        self.voices[index].state = VoiceState::Ended;
                        return Ok(None);
                    }
                    decoded.extend_from_slice(&self.decode_scratch[..count]);
                    if decoded.len() == start {
                        self.voices[index].state = VoiceState::Ended;
                        return Err(super::error::RfvpError::InvalidData);
                    }
                }
                let base = src_frame * channels;
                let left = decoded[base];
                let right = if channels == 2 {
                    decoded[base + 1]
                } else {
                    left
                };
                Ok(Some((left, right)))
            }
        }
    }

    fn compact_voice(&mut self, index: usize) {
        let channels = usize::from(self.voices[index].desc.channels);
        let consumed_frames = (self.voices[index].phase >> 32) as usize;
        let VoiceSource::Ogg { decoded, .. } = &mut self.voices[index].source else {
            return;
        };
        if consumed_frames == 0 {
            return;
        }
        let consumed_samples = consumed_frames.saturating_mul(channels).min(decoded.len());
        if consumed_samples > 0 {
            decoded.drain(..consumed_samples);
            self.voices[index].phase -= (consumed_samples / channels) as u64 * (1u64 << 32);
        }
    }

    fn advance_fade(&mut self, index: usize) {
        let voice = &mut self.voices[index];
        if voice.fade_remaining_frames == 0 {
            return;
        }
        voice.fade_remaining_frames -= 1;
        let done = voice.fade_total_frames - voice.fade_remaining_frames;
        let t = done as f32 / voice.fade_total_frames.max(1) as f32;
        voice.gain = voice.fade_start_gain + (voice.fade_target_gain - voice.fade_start_gain) * t;
        if voice.fade_remaining_frames == 0 {
            voice.gain = voice.fade_target_gain;
            if voice.state == VoiceState::Stopping {
                voice.state = VoiceState::Ended;
            }
        }
    }

    fn replace_loaded(&mut self, id: AudioStreamId, audio: LoadedAudio) {
        self.destroy_stream(id);
        self.loaded.push((id, audio));
    }

    fn ensure_voice_capacity(&self, kind: AudioSlotKind) -> RfvpResult<()> {
        let bgm = self
            .voices
            .iter()
            .filter(|voice| voice.kind == AudioSlotKind::Bgm)
            .count();
        let se = self
            .voices
            .iter()
            .filter(|voice| voice.kind == AudioSlotKind::Se)
            .count();
        if self.voices.len() >= self.config.max_active_total {
            return Err(super::error::RfvpError::CapacityExceeded);
        }
        match kind {
            AudioSlotKind::Bgm if bgm >= self.config.max_active_bgm => {
                Err(super::error::RfvpError::CapacityExceeded)
            }
            AudioSlotKind::Se if se >= self.config.max_active_se => {
                Err(super::error::RfvpError::CapacityExceeded)
            }
            _ => Ok(()),
        }
    }

    fn voice_index(&self, id: AudioStreamId) -> Option<usize> {
        self.voices.iter().position(|voice| voice.id == id)
    }

    fn remove_voice(&mut self, id: AudioStreamId) {
        if let Some(index) = self.voice_index(id) {
            self.remove_voice_at(index);
        }
    }

    fn remove_voice_at(&mut self, index: usize) {
        let mut voice = self.voices.swap_remove(index);
        if let VoiceSource::Ogg { decoder, .. } = &mut voice.source {
            if let Some(decoder) = decoder.take() {
                self.backend.close(decoder);
            }
        }
    }
}

impl<B: SoftAudioVorbis> Drop for SoftAudioMixer<B> {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn is_ogg(kind: EncodedAudioKind, bytes: &[u8]) -> bool {
    kind == EncodedAudioKind::Ogg
        || (kind == EncodedAudioKind::Unknown && bytes.len() >= 4 && &bytes[0..4] == b"OggS")
}

fn phase_step(source_rate: u32, output_rate: u32) -> RfvpResult<u64> {
    if source_rate == 0 || output_rate == 0 {
        return Err(super::error::RfvpError::InvalidArgument);
    }
    Ok(((source_rate as u64) << 32) / output_rate as u64)
}

fn frames_from_ms(ms: u32, sample_rate: u32) -> u64 {
    (u64::from(ms) * u64::from(sample_rate)) / 1000
}

fn channel_gains(volume: f32, pan: f32) -> (f32, f32) {
    let volume = volume.max(0.0);
    let pan = pan.clamp(-1.0, 1.0);
    let left = volume * if pan > 0.0 { 1.0 - pan } else { 1.0 };
    let right = volume * if pan < 0.0 { 1.0 + pan } else { 1.0 };
    (left, right)
}

fn float_to_i16(sample: f32) -> i16 {
    let clamped = sample.clamp(-1.0, 1.0);
    if clamped >= 0.0 {
        (clamped * i16::MAX as f32) as i16
    } else {
        (clamped * -(i16::MIN as f32)) as i16
    }
}

fn clamp_i32_to_i16(value: i32) -> i16 {
    value.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

fn decode_wav_i16(kind: EncodedAudioKind, bytes: &[u8]) -> RfvpResult<(AudioStreamDesc, Vec<i16>)> {
    if kind != EncodedAudioKind::Unknown && kind != EncodedAudioKind::Wav {
        return Err(super::error::RfvpError::Unsupported);
    }
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(super::error::RfvpError::Unsupported);
    }
    let mut offset = 12usize;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut format = 0u16;
    let mut data: Option<&[u8]> = None;
    while offset
        .checked_add(8)
        .ok_or(super::error::RfvpError::CapacityExceeded)?
        <= bytes.len()
    {
        let id = &bytes[offset..offset + 4];
        let size = read_u32_le(bytes, offset + 4)? as usize;
        offset += 8;
        let end = offset
            .checked_add(size)
            .ok_or(super::error::RfvpError::CapacityExceeded)?;
        if end > bytes.len() {
            return Err(super::error::RfvpError::InvalidData);
        }
        match id {
            b"fmt " => {
                if size < 16 {
                    return Err(super::error::RfvpError::InvalidData);
                }
                format = read_u16_le(bytes, offset)?;
                channels = read_u16_le(bytes, offset + 2)?;
                sample_rate = read_u32_le(bytes, offset + 4)?;
                bits_per_sample = read_u16_le(bytes, offset + 14)?;
            }
            b"data" => data = Some(&bytes[offset..end]),
            _ => {}
        }
        offset = end + (size & 1);
    }
    if channels == 0 || channels > 2 || sample_rate == 0 {
        return Err(super::error::RfvpError::Unsupported);
    }
    let data = data.ok_or(super::error::RfvpError::InvalidData)?;
    let samples = match (format, bits_per_sample) {
        (1, 8) => data
            .iter()
            .map(|sample| ((*sample as i16) - 128) << 8)
            .collect(),
        (1, 16) => {
            if data.len() % 2 != 0 {
                return Err(super::error::RfvpError::InvalidData);
            }
            let mut samples = Vec::with_capacity(data.len() / 2);
            for chunk in data.chunks_exact(2) {
                samples.push(i16::from_le_bytes([chunk[0], chunk[1]]));
            }
            samples
        }
        (3, 32) => {
            if data.len() % 4 != 0 {
                return Err(super::error::RfvpError::InvalidData);
            }
            let mut samples = Vec::with_capacity(data.len() / 4);
            for chunk in data.chunks_exact(4) {
                samples.push(float_to_i16(f32::from_le_bytes([
                    chunk[0], chunk[1], chunk[2], chunk[3],
                ])));
            }
            samples
        }
        _ => return Err(super::error::RfvpError::Unsupported),
    };
    Ok((
        AudioStreamDesc {
            sample_rate,
            channels,
            sample_format: AudioSampleFormat::I16,
        },
        samples,
    ))
}

fn read_u16_le(bytes: &[u8], offset: usize) -> RfvpResult<u16> {
    let end = offset
        .checked_add(2)
        .ok_or(super::error::RfvpError::CapacityExceeded)?;
    let slice = bytes
        .get(offset..end)
        .ok_or(super::error::RfvpError::EndOfFile)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> RfvpResult<u32> {
    let end = offset
        .checked_add(4)
        .ok_or(super::error::RfvpError::CapacityExceeded)?;
    let slice = bytes
        .get(offset..end)
        .ok_or(super::error::RfvpError::EndOfFile)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Produces `total_frames` frames of a ramp, then reports end of stream until rewound.
    struct RampVorbis {
        total_frames: usize,
    }

    struct RampDecoder {
        position: usize,
    }

    impl SoftAudioVorbis for RampVorbis {
        type Decoder = RampDecoder;

        fn open(&mut self, _bytes: &[u8]) -> RfvpResult<(Self::Decoder, AudioStreamDesc)> {
            Ok((
                RampDecoder { position: 0 },
                AudioStreamDesc {
                    sample_rate: 48_000,
                    channels: 2,
                    sample_format: AudioSampleFormat::I16,
                },
            ))
        }

        fn decode_interleaved_i16(
            &mut self,
            decoder: &mut Self::Decoder,
            out_samples: &mut [i16],
        ) -> RfvpResult<usize> {
            let frames = (out_samples.len() / 2).min(self.total_frames - decoder.position);
            for frame in 0..frames {
                let value = ((decoder.position + frame) % 1000) as i16;
                out_samples[frame * 2] = value;
                out_samples[frame * 2 + 1] = value;
            }
            decoder.position += frames;
            Ok(frames * 2)
        }

        fn seek_start(&mut self, decoder: &mut Self::Decoder) -> RfvpResult<()> {
            decoder.position = 0;
            Ok(())
        }

        fn close(&mut self, _decoder: Self::Decoder) {}
    }

    fn decoded_len(mixer: &SoftAudioMixer<RampVorbis>) -> usize {
        match &mixer.voices[0].source {
            VoiceSource::Ogg { decoded, .. } => decoded.len(),
            VoiceSource::Pcm => 0,
        }
    }

    #[test]
    fn looping_ogg_voice_keeps_a_bounded_decode_window() {
        let config = SoftAudioConfig::default();
        let mut mixer = SoftAudioMixer::new(
            RampVorbis {
                total_frames: 10_000,
            },
            config,
        );
        let id = AudioStreamId::bgm(0);
        mixer
            .load_encoded(id, EncodedAudioKind::Ogg, b"OggS")
            .unwrap();
        mixer
            .play(
                id,
                AudioParams {
                    repeat: true,
                    ..AudioParams::default()
                },
                0,
            )
            .unwrap();

        // 600 chunks of 1024 frames is ~61 loops of the 10_000 frame track.
        let mut out = vec![0i16; config.mix_frames * 2];
        let mut peak = 0;
        for _ in 0..600 {
            assert!(mixer.mix_next(&mut out).unwrap());
            peak = peak.max(decoded_len(&mixer));
        }

        // A couple of mix chunks of decoded samples at most, never the whole stream.
        assert!(
            peak <= config.mix_frames * 2 * 4,
            "decode window grew to {peak} samples"
        );
        // The loop itself must keep producing audio.
        assert!(out.iter().any(|sample| *sample != 0));
    }
}
