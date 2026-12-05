//! Binary NG frame encoding, ISO 14443-A CRC, and streaming decoder for PM5.

use crate::error::{Error, Result};

/// Preamble magic bytes for NG host -> device commands (`"PM3a"` LE).
pub const CMD_MAGIC: u32 = 0x6133_4D50;
/// Preamble magic bytes for NG device -> host responses (`"PM3b"` LE).
pub const RESP_MAGIC: u32 = 0x6233_4D50;
/// Placeholder postamble magic when CRC is omitted (`"a3"` LE).
pub const CMD_POSTAMBLE_MAGIC: u16 = 0x3361;
/// Placeholder postamble magic when CRC is omitted (`"b3"` LE).
pub const RESP_POSTAMBLE_MAGIC: u16 = 0x3362;
/// Maximum payload bytes inside a single PM5 NG command frame.
pub const MAX_NG_DATA_SIZE: usize = 4064;
/// Maximum response payload accepted by the streaming decoder.
pub const MAX_RESP_DATA_SIZE: usize = 4096;
/// Bounded decoder accumulation limit to guard against runaway streams.
const MAX_BUFFER_BYTES: usize = 64 * 1024;

const CMD_HEADER_LEN: usize = 8;
const RESP_HEADER_LEN: usize = 10;
const POSTAMBLE_LEN: usize = 2;

/// Computes the ISO/IEC 14443-A 16-bit CRC (initial `0x6363`, polynomial `0x8408` reflected).
///
/// The Proxmark NG wire postamble carries `crc.to_be_bytes()` (high byte first on the wire).
pub fn crc14443a(data: &[u8]) -> u16 {
    let mut crc = 0x6363u16;
    for &byte in data {
        let mut ch = byte ^ (crc as u8);
        ch ^= ch << 4;
        crc = (crc >> 8) ^ ((ch as u16) << 8) ^ ((ch as u16) << 3) ^ ((ch as u16) >> 4);
    }
    crc
}

/// Encodes one Proxmark NG command frame (`PM3a` header + payload + 2-byte postamble).
pub fn encode_ng_command(cmd: u16, payload: &[u8], use_crc: bool) -> Result<Vec<u8>> {
    if payload.len() > MAX_NG_DATA_SIZE {
        return Err(Error::FrameTooLarge(payload.len()));
    }
    let len_ng = ((payload.len() as u16) & 0x7FFF) | 0x8000;
    let mut frame = Vec::with_capacity(CMD_HEADER_LEN + payload.len() + POSTAMBLE_LEN);
    frame.extend_from_slice(&CMD_MAGIC.to_le_bytes());
    frame.extend_from_slice(&len_ng.to_le_bytes());
    frame.extend_from_slice(&cmd.to_le_bytes());
    frame.extend_from_slice(payload);
    let post = if use_crc {
        crc14443a(&frame).to_be_bytes()
    } else {
        CMD_POSTAMBLE_MAGIC.to_le_bytes()
    };
    frame.extend_from_slice(&post);
    Ok(frame)
}

/// Decoded Proxmark NG response frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pm5Response {
    pub cmd: u16,
    pub ng: bool,
    pub status: i8,
    pub reason: i8,
    pub data: Vec<u8>,
}

/// Streaming decoder that resynchronizes on `"PM3b"` headers across arbitrary chunk boundaries.
#[derive(Default)]
pub struct Pm5Decoder {
    buf: Vec<u8>,
}

impl Pm5Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds incoming bytes and returns every valid response frame completed.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Pm5Response>> {
        if self.buf.len().saturating_add(chunk.len()) > MAX_BUFFER_BYTES {
            self.buf.clear();
            return Err(Error::FrameTooLarge(MAX_BUFFER_BYTES));
        }
        self.buf.extend_from_slice(chunk);

        let mut frames = Vec::new();
        let magic = RESP_MAGIC.to_le_bytes();
        let placeholder_post = RESP_POSTAMBLE_MAGIC.to_le_bytes();

        loop {
            let Some(pos) = self.buf.windows(4).position(|w| w == magic) else {
                if self.buf.len() > 3 {
                    let keep_from = self.buf.len() - 3;
                    self.buf.drain(..keep_from);
                }
                break;
            };
            if pos > 0 {
                self.buf.drain(..pos);
            }
            if self.buf.len() < RESP_HEADER_LEN {
                break;
            }

            let len_ng = u16::from_le_bytes([self.buf[4], self.buf[5]]);
            let length = usize::from(len_ng & 0x7FFF);
            if length > MAX_RESP_DATA_SIZE {
                // Resynchronize past a false magic occurrence.
                self.buf.drain(..1);
                continue;
            }

            let total = RESP_HEADER_LEN + length + POSTAMBLE_LEN;
            if self.buf.len() < total {
                break;
            }

            let post = [
                self.buf[RESP_HEADER_LEN + length],
                self.buf[RESP_HEADER_LEN + length + 1],
            ];
            let expected_crc = crc14443a(&self.buf[..RESP_HEADER_LEN + length]).to_be_bytes();
            if post != placeholder_post && post != expected_crc {
                // Corrupt frame or false sync marker: advance 1 byte and resync.
                self.buf.drain(..1);
                continue;
            }

            let status = self.buf[6] as i8;
            let reason = self.buf[7] as i8;
            let cmd = u16::from_le_bytes([self.buf[8], self.buf[9]]);
            let data = self.buf[RESP_HEADER_LEN..RESP_HEADER_LEN + length].to_vec();
            self.buf.drain(..total);

            frames.push(Pm5Response {
                cmd,
                ng: (len_ng & 0x8000) != 0,
                status,
                reason,
                data,
            });
        }

        Ok(frames)
    }

    /// Bytes currently buffered while waiting for a frame completion.
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }
}
