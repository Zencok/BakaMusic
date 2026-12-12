//! One bounded compressed packet at a time; never caches a track.
use crate::{PlaybackError, Result, source::AudioSource};
use std::io::{Read, Seek, SeekFrom};
pub struct RawPackets {
    pub source: AudioSource,
    pub packet: Vec<u8>,
}
impl RawPackets {
    pub fn new(source: AudioSource) -> Self {
        Self {
            source,
            packet: Vec::new(),
        }
    }
    pub fn rewind(&mut self) -> Result<()> {
        self.source
            .seek(SeekFrom::Start(0))
            .map_err(|e| PlaybackError::new("SOURCE_IO", e.to_string()))?;
        Ok(())
    }
    pub fn next(&mut self, av3a: bool) -> Result<bool> {
        let at = self
            .source
            .stream_position()
            .map_err(|e| PlaybackError::new("SOURCE_IO", e.to_string()))?;
        let remaining = self.source.byte_len().saturating_sub(at);
        if remaining == 0 {
            self.packet.clear();
            return Ok(false);
        }
        let mut head = [0u8; 32];
        let n = remaining.min(head.len() as u64) as usize;
        self.source
            .read_exact(&mut head[..n])
            .map_err(|e| PlaybackError::new("SOURCE_IO", e.to_string()))?;
        let size = if av3a {
            baka_av3a_core::FrameHeader::parse(&head[..n])
                .map_err(|e| PlaybackError::new("AV3A_INVALID_STREAM", e.to_string()))?
                .frame_bytes()
        } else {
            ac4_header(&head[..n])?.2
        };
        if size == 0 || size > 16 * 1024 * 1024 || size as u64 > remaining {
            return Err(PlaybackError::new(
                "INVALID_PACKET_SIZE",
                "invalid compressed packet size",
            ));
        }
        self.source
            .seek_relative(-(n as i64))
            .map_err(|e| PlaybackError::new("SOURCE_IO", e.to_string()))?;
        self.packet.resize(size, 0);
        self.source
            .read_exact(&mut self.packet)
            .map_err(|e| PlaybackError::new("SOURCE_IO", e.to_string()))?;
        Ok(true)
    }
}

pub(super) fn ac4_header(head: &[u8]) -> Result<(usize, usize, usize)> {
    let n = head.len();
    if n < 4 || head[0] != 0xac || !matches!(head[1], 0x40 | 0x41) {
        return Err(PlaybackError::new(
            "AC4_INVALID_STREAM",
            "invalid or truncated AC4 header",
        ));
    }
    let short = u16::from_be_bytes([head[2], head[3]]) as usize;
    let (header, payload) = if short == 0xffff {
        if n < 7 {
            return Err(PlaybackError::new(
                "AC4_INVALID_STREAM",
                "truncated AC4 header",
            ));
        }
        (
            7,
            ((head[4] as usize) << 16) | ((head[5] as usize) << 8) | head[6] as usize,
        )
    } else {
        (4, short)
    };
    Ok((
        header,
        payload,
        header + payload + if head[1] == 0x41 { 2 } else { 0 },
    ))
}
