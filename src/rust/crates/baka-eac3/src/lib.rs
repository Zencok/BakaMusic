//! Bounded E-AC-3 programme decoding with explicit JOC speaker reconstruction.
use openjoc_api::admission::{AdmissionPolicy, JocClassification, inspect_complete_access_unit};
use openjoc_api::{OpenJocConfig, OpenJocPacket, OpenJocSession};
use openjoc_eac3::{AccessUnitParse, JocAccessUnitPcmDecoder, parse_access_unit_bounds};
use std::{collections::VecDeque, fmt};

pub const MAX_INPUT_BYTES: usize = openjoc_eac3::GENERAL_MAX_ACCESS_UNIT_BYTES + 8;
const MAX_QUEUED_FRAMES: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
fn err(e: impl fmt::Display) -> Error {
    Error(e.to_string())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RawProfile {
    pub is_joc: bool,
    bitstream_id: u8,
    bitstream_mode: Option<u8>,
    audio_coding_mode: u8,
    lfe_on: bool,
}

/// Inspect one complete, single-syncframe programme without synthesizing PCM.
/// More complex carriage remains on the sequential decoder path.
pub fn inspect_raw_unit(bytes: &[u8], eos: bool) -> Option<(usize, RawProfile)> {
    let AccessUnitParse::Complete(size) = parse_access_unit_bounds(bytes, eos).ok()? else {
        return None;
    };
    let unit = bytes.get(..size)?;
    let inspected =
        inspect_complete_access_unit(unit, AdmissionPolicy::StrictOrObservedVendor).ok()?;
    if inspected.frames.len() != 1
        || inspected.frames[0].header.stream_type != openjoc_eac3::StreamType::Independent
        || inspected.unit.sample_rate != 48000
        || inspected.unit.samples != 1536
    {
        return None;
    }
    let is_joc = match inspected.classification {
        JocClassification::ConfirmedJoc => true,
        JocClassification::ConfirmedNonJoc => false,
        JocClassification::InvalidOrUnsupported => return None,
    };
    let bsi = openjoc_eac3::parse_bsi(unit).ok()?;
    Some((
        size,
        RawProfile {
            is_joc,
            bitstream_id: bsi.bitstream_id,
            bitstream_mode: bsi.bitstream_mode,
            audio_coding_mode: bsi.audio_coding_mode,
            lfe_on: bsi.lfe_on,
        },
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputInfo {
    pub sample_rate: u32,
    pub channel_labels: Vec<String>,
    /// Causal decoder delay; timestamps do not subtract this delay.
    pub latency_samples: usize,
    /// Added output delay with an equal EOF tail; safe to trim for coded duration.
    /// This excludes inherent codec/QMF delay retained in the sample timeline.
    pub presentation_trim_samples: usize,
    pub is_joc: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub struct PcmFrame {
    pub sample_rate: u32,
    pub channel_labels: Vec<String>,
    pub sample_count: usize,
    pub pts_samples: i64,
    /// Complete non-JOC access unit start relative to the latest reset.
    pub unit_offset: Option<u64>,
    pub interleaved_f32: Vec<f32>,
}

pub struct NativeEac3Decoder {
    base: JocAccessUnitPcmDecoder,
    joc: OpenJocSession,
    pending: Vec<u8>,
    queue: VecDeque<PcmFrame>,
    info: Option<OutputInfo>,
    next_pts: i64,
    consumed_bytes: u64,
    finished: bool,
    failed: bool,
    dither: Vec<f64>,
    config: Option<Dec3Config>,
}
impl NativeEac3Decoder {
    pub fn new() -> Result<Self, Error> {
        let config = OpenJocConfig {
            speaker_layout: "7.1.4".into(),
            ..Default::default()
        };
        let mut seed = 0x6d2b_79f5_u32;
        let dither = (0..32768)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (f64::from(seed) / f64::from(u32::MAX) - 0.5) * 0.5
            })
            .collect();
        Ok(Self {
            base: JocAccessUnitPcmDecoder::new(),
            joc: OpenJocSession::new(config).map_err(err)?,
            pending: Vec::new(),
            queue: VecDeque::new(),
            info: None,
            next_pts: 0,
            consumed_bytes: 0,
            finished: false,
            failed: false,
            dither,
            config: None,
        })
    }
    /// Pin container descriptors; every complete in-band programme must agree.
    pub fn with_config(config: Dec3Config) -> Result<Self, Error> {
        let mut decoder = Self::new()?;
        decoder.config = Some(config);
        Ok(decoder)
    }
    pub fn output_info(&self) -> Option<OutputInfo> {
        self.info.clone()
    }
    pub fn receive_frame(&mut self) -> Option<PcmFrame> {
        self.queue.pop_front()
    }
    pub fn reset(&mut self) -> Result<(), Error> {
        *self = match self.config.clone() {
            Some(config) => Self::with_config(config)?,
            None => Self::new()?,
        };
        Ok(())
    }
    /// Supply arbitrary byte fragments, draining output after each call. A failed
    /// stream requires reset, so partial decode can never be mistaken for success.
    pub fn push_bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if self.finished || self.failed {
            return Err(err("decoder requires reset"));
        }
        let result = self.push_inner(bytes);
        if result.is_err() {
            self.failed = true;
            self.queue.clear();
        }
        result
    }
    fn push_inner(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > MAX_INPUT_BYTES {
            return Err(err("input fragment exceeds bound"));
        }
        for chunk in bytes.chunks(8) {
            if self.pending.len() + chunk.len() > MAX_INPUT_BYTES {
                return Err(err("access unit exceeds bound"));
            }
            self.pending.extend_from_slice(chunk);
            self.process(false)?;
        }
        Ok(())
    }
    fn process(&mut self, eos: bool) -> Result<(), Error> {
        while !self.pending.is_empty() {
            match parse_access_unit_bounds(&self.pending, eos).map_err(err)? {
                AccessUnitParse::NeedMore => break,
                AccessUnitParse::Complete(size) => {
                    let bytes: Vec<_> = self.pending.drain(..size).collect();
                    self.decode_unit(&bytes)?;
                    self.consumed_bytes = self
                        .consumed_bytes
                        .checked_add(size as u64)
                        .ok_or_else(|| err("access unit byte offset overflow"))?;
                }
            }
        }
        Ok(())
    }
    fn decode_unit(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if self.queue.len() >= MAX_QUEUED_FRAMES {
            return Err(err("receive PCM before pushing more audio"));
        }
        let inspected =
            inspect_complete_access_unit(bytes, AdmissionPolicy::StrictOrObservedVendor)
                .map_err(err)?;
        if let Some(config) = &self.config {
            config.validate_inspection(bytes, &inspected)?;
        }
        if inspected.unit.sample_rate != 48000 || inspected.unit.samples != 1536 {
            return Err(err("only complete 48 kHz E-AC-3 programmes are supported"));
        }
        let is_joc = match inspected.classification {
            JocClassification::ConfirmedJoc => true,
            JocClassification::ConfirmedNonJoc => false,
            JocClassification::InvalidOrUnsupported => {
                return Err(err(
                    "unsupported JOC metadata; base-only fallback is forbidden",
                ));
            }
        };
        if self.info.as_ref().is_some_and(|info| info.is_joc != is_joc) {
            return Err(err("E-AC-3/JOC mode changed without reset"));
        }
        if is_joc {
            let status = self
                .joc
                .push_packet(OpenJocPacket {
                    data: bytes,
                    pts_samples: None,
                    discontinuity: false,
                    preroll: false,
                })
                .map_err(err)?;
            if status == openjoc_api::OpenJocStatus::OutputPending {
                return Err(err(
                    "JOC output was not consumed; access unit was not accepted",
                ));
            }
            let output = self.joc.output_info();
            if self.info.is_none() {
                self.info = Some(OutputInfo {
                    sample_rate: 48000,
                    channel_labels: output.channel_labels,
                    latency_samples: output.latency_samples,
                    presentation_trim_samples: openjoc_api::FINAL_LINKED_GAIN_LATENCY_SAMPLES,
                    is_joc: true,
                });
            }
            self.collect_joc()?;
        } else {
            let pcm = self
                .base
                .decode_with_policy(
                    bytes,
                    &inspected.frames,
                    inspected.unit,
                    &self.dither,
                    openjoc_eac3::InternalBasePolicy::DynamicRange(
                        openjoc_eac3::DynamicRangeControl::Line,
                    ),
                )
                .map_err(err)?
                .with_dialnorm_applied();
            let mut labels: Vec<_> = pcm
                .channel_locations
                .iter()
                .map(|c| c.label().to_owned())
                .collect();
            let mut planes = pcm.channels;
            if let Some(lfe) = pcm.lfe {
                labels.push(
                    pcm.lfe_location
                        .ok_or_else(|| err("LFE has no location"))?
                        .label()
                        .into(),
                );
                planes.push(lfe);
            }
            let mut interleaved = Vec::with_capacity(1536 * labels.len());
            for sample in 0..1536 {
                for plane in &planes {
                    interleaved
                        .push(*plane.get(sample).ok_or_else(|| err("short PCM plane"))? as f32);
                }
            }
            self.publish(labels, interleaved, 1536, false, 256)?;
        }
        Ok(())
    }
    fn collect_joc(&mut self) -> Result<(), Error> {
        while let Some(frame) = self.joc.receive_frame() {
            self.publish(
                frame.channel_labels,
                frame.interleaved_f32,
                frame.sample_count,
                true,
                self.joc.latency_samples(),
            )?;
        }
        Ok(())
    }
    fn publish(
        &mut self,
        labels: Vec<String>,
        data: Vec<f32>,
        samples: usize,
        is_joc: bool,
        latency: usize,
    ) -> Result<(), Error> {
        if labels.is_empty()
            || labels.len() > 16
            || data.len() != labels.len() * samples
            || !data.iter().all(|s| s.is_finite())
            || self.queue.len() >= MAX_QUEUED_FRAMES
        {
            return Err(err("invalid or excessive PCM output"));
        }
        let info = OutputInfo {
            sample_rate: 48000,
            channel_labels: labels.clone(),
            latency_samples: latency,
            presentation_trim_samples: if is_joc {
                openjoc_api::FINAL_LINKED_GAIN_LATENCY_SAMPLES
            } else {
                0
            },
            is_joc,
        };
        if self.info.as_ref().is_some_and(|old| old != &info) {
            return Err(err("programme layout changed without reset"));
        }
        self.info = Some(info);
        let pts = self.next_pts;
        self.next_pts = pts
            .checked_add(samples as i64)
            .ok_or_else(|| err("PCM timestamp overflow"))?;
        self.queue.push_back(PcmFrame {
            sample_rate: 48000,
            channel_labels: labels,
            sample_count: samples,
            pts_samples: pts,
            unit_offset: (!is_joc).then_some(self.consumed_bytes),
            interleaved_f32: data,
        });
        Ok(())
    }
    /// Finalize framing and expose renderer tails. Idempotent after success.
    pub fn finish(&mut self) -> Result<(), Error> {
        if self.failed {
            return Err(err("decoder requires reset"));
        }
        if self.finished {
            return Ok(());
        }
        let result = (|| {
            self.process(true)?;
            if self.info.as_ref().is_some_and(|i| i.is_joc) {
                self.joc.drain().map_err(err)?;
                self.collect_joc()?;
            }
            Ok(())
        })();
        if result.is_err() {
            self.failed = true;
            self.queue.clear();
        } else {
            self.finished = true;
        }
        result
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dec3Config {
    pub sample_rate: u32,
    pub channel_count: usize,
    pub joc: bool,
    specific: openjoc_container::cmaf::Ec3SpecificBox,
}
impl Dec3Config {
    /// Compare container descriptors with one complete, fully framed access unit.
    pub fn validate_access_unit(&self, bytes: &[u8]) -> Result<(), Error> {
        let inspected =
            inspect_complete_access_unit(bytes, AdmissionPolicy::StrictOrObservedVendor)
                .map_err(err)?;
        self.validate_inspection(bytes, &inspected)
    }
    fn validate_inspection(
        &self,
        bytes: &[u8],
        inspected: &openjoc_api::admission::AccessUnitInspection,
    ) -> Result<(), Error> {
        let is_joc = match inspected.classification {
            JocClassification::ConfirmedJoc => true,
            JocClassification::ConfirmedNonJoc => false,
            JocClassification::InvalidOrUnsupported => {
                return Err(err("unsupported JOC access unit"));
            }
        };
        if is_joc != self.joc || inspected.unit.sample_rate != self.sample_rate {
            return Err(err("in-band programme disagrees with dec3 profile or rate"));
        }
        if is_joc {
            let metadata =
                openjoc_eac3::parse_joc_access_unit(bytes, &inspected.frames, inspected.unit)
                    .map_err(err)?
                    .ok_or_else(|| err("missing JOC access-unit metadata"))?;
            if metadata.complexity_index != self.specific.complexity_index_type_a {
                return Err(err("in-band JOC complexity disagrees with dec3"));
            }
        }
        let descriptor = &self.specific.independent_substreams[0];
        let mut dependent_count = 0;
        let mut channel_locations = 0;
        let mut seen_independent = false;
        for entry in &inspected.frames {
            let bsi = openjoc_eac3::parse_bsi(
                &bytes[entry.offset..entry.offset + entry.header.frame_size],
            )
            .map_err(err)?;
            if entry.header.stream_type == openjoc_eac3::StreamType::Independent {
                if seen_independent
                    && (dependent_count != descriptor.dependent_substreams
                        || (dependent_count > 0).then_some(channel_locations)
                            != descriptor.chan_loc)
                {
                    return Err(err("dependent programme disagrees with dec3"));
                }
                if bsi.bitstream_id != descriptor.bsid
                    || bsi.audio_coding_mode != descriptor.acmod
                    || bsi.lfe_on != descriptor.lfe_on
                {
                    return Err(err("in-band bsid/acmod/LFE disagrees with dec3"));
                }
                seen_independent = true;
                dependent_count = 0;
                channel_locations = 0;
            } else if entry.header.stream_type == openjoc_eac3::StreamType::Dependent {
                dependent_count += 1;
                let map = bsi.channel_map.ok_or_else(|| {
                    err("dependent dec3 validation requires explicit channel map")
                })?;
                if map & 0x0005 != 0 {
                    return Err(err("dependent channel map cannot be represented by dec3"));
                }
                for (map_bit, location_bit) in [
                    (5, 0),
                    (6, 1),
                    (7, 2),
                    (8, 3),
                    (9, 4),
                    (10, 5),
                    (11, 6),
                    (12, 7),
                    (14, 8),
                ] {
                    if map & (1 << (15 - map_bit)) != 0 {
                        channel_locations |= 1 << location_bit;
                    }
                }
            } else {
                return Err(err(
                    "legacy AC-3 carriage disagrees with ec-3 configuration",
                ));
            }
        }
        if dependent_count != descriptor.dependent_substreams
            || (dependent_count > 0 && Some(channel_locations) != descriptor.chan_loc)
        {
            return Err(err("dependent programme disagrees with dec3"));
        }
        Ok(())
    }
}
/// Validate bounded `dec3` syntax without imposing native decoder capabilities.
/// Accepts a complete box or its payload. Success does not establish playback
/// support; system decoders retain responsibility for their supported profiles.
pub fn validate_dec3_structure(bytes: &[u8]) -> Result<(), Error> {
    parse_dec3_structure(bytes).map(|_| ())
}

fn parse_dec3_structure(bytes: &[u8]) -> Result<openjoc_container::cmaf::Ec3SpecificBox, Error> {
    if bytes.len() > 256 {
        return Err(err("dec3 exceeds bound"));
    }
    let boxed;
    let bytes = if bytes.get(4..8) == Some(b"dec3") {
        bytes
    } else {
        boxed = [
            (u32::try_from(bytes.len() + 8).map_err(err)?)
                .to_be_bytes()
                .as_slice(),
            b"dec3",
            bytes,
        ]
        .concat();
        &boxed
    };
    let config = openjoc_container::cmaf::parse_ec3_specific_box(bytes).map_err(err)?;
    // TS 102 366 F.6.2.4 inherits E.1.3.1.4/Table E.1.2: code 3
    // is reserved. This is a format restriction, not our native 48 kHz scope.
    if config
        .independent_substreams
        .iter()
        .any(|stream| stream.fscod == 3)
    {
        return Err(err("reserved dec3 sample-rate code"));
    }
    Ok(config)
}

/// Validate `dec3` syntax and the native adapter's supported profile.
/// Only one 48 kHz programme is admitted.
pub fn validate_dec3(bytes: &[u8]) -> Result<Dec3Config, Error> {
    let config = parse_dec3_structure(bytes)?;
    if config.independent_substreams.len() != 1 {
        return Err(err("multiple E-AC-3 programmes are unsupported"));
    }
    let stream = &config.independent_substreams[0];
    if stream.fscod != 0 || stream.bsid != 16 || stream.asvc || stream.dependent_substreams > 8 {
        return Err(err("unsupported E-AC-3 programme configuration"));
    }
    let base = [2, 1, 2, 3, 3, 4, 4, 5][usize::from(stream.acmod)];
    let channel_count = base
        + usize::from(stream.lfe_on)
        + stream.chan_loc.map_or(0, |map| {
            (0..9)
                .filter(|bit| map & (1 << bit) != 0)
                .map(|bit| {
                    if matches!(bit, 0 | 1 | 4 | 5 | 6) {
                        2
                    } else {
                        1
                    }
                })
                .sum::<usize>()
        });
    if channel_count > 16
        || (config.flag_ec3_extension_type_a && config.complexity_index_type_a == 0)
    {
        return Err(err("invalid E-AC-3 layout or JOC complexity"));
    }
    Ok(Dec3Config {
        sample_rate: 48000,
        channel_count,
        joc: config.flag_ec3_extension_type_a,
        specific: config,
    })
}
