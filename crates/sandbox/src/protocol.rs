//! Binary stdin/stdout framing shared by the sandbox parent and child.

use std::io::{ErrorKind, Read, Write};

use serde::{Deserialize, Serialize};

/// Magic header of a binary RGBA frame response.
pub const FRAME_MAGIC: [u8; 4] = *b"XSB0";
/// Magic header of the child's initial adapter handshake.
pub const HELLO_MAGIC: [u8; 4] = *b"XSH0";
/// Fixed byte size of a [`FrameReq`] on the wire.
pub const FRAME_REQ_LEN: usize = 12;
const MAX_HELLO_LEN: usize = 64 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unexpected end of stream")]
    UnexpectedEof,
    #[error("invalid {kind} magic: {got:02x?}")]
    BadMagic { kind: &'static str, got: [u8; 4] },
    #[error(
        "frame payload length {len} does not match requested {width}x{height} RGBA ({expected} bytes)"
    )]
    FrameLength {
        len: usize,
        expected: usize,
        width: u32,
        height: u32,
    },
    #[error("frame for {width}x{height} is too large for the wire format")]
    FrameTooLarge { width: u32, height: u32 },
    #[error("frame dimensions must be non-zero")]
    InvalidDimensions,
    #[error("frame size {width}x{height} exceeds maximum {max_width}x{max_height}")]
    DimensionsTooLarge {
        width: u32,
        height: u32,
        max_width: u32,
        max_height: u32,
    },
    #[error("frame payload size mismatch: expected {expected} bytes, got {got}")]
    PayloadSize { expected: usize, got: usize },
    #[error("hello payload is too large: {len} bytes (max {max})")]
    HelloTooLarge { len: usize, max: usize },
    #[error("hello encode failed: {0}")]
    Encode(String),
    #[error("hello decode failed: {0}")]
    Decode(String),
}

/// A fixed-size frame request: 3 little-endian `u32` fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameReq {
    pub width: u32,
    pub height: u32,
    pub frame: u32,
}

impl FrameReq {
    pub fn new(width: u32, height: u32, frame: u32) -> Self {
        Self {
            width,
            height,
            frame,
        }
    }

    pub fn from_bytes(bytes: [u8; FRAME_REQ_LEN]) -> Self {
        Self {
            width: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            height: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            frame: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
        }
    }

    pub fn to_bytes(self) -> [u8; FRAME_REQ_LEN] {
        let mut out = [0u8; FRAME_REQ_LEN];
        out[0..4].copy_from_slice(&self.width.to_le_bytes());
        out[4..8].copy_from_slice(&self.height.to_le_bytes());
        out[8..12].copy_from_slice(&self.frame.to_le_bytes());
        out
    }

    /// Expected RGBA payload length, checked before allocating anything from the wire.
    pub fn expected_len(self) -> Result<usize, ProtocolError> {
        if self.width == 0 || self.height == 0 {
            return Err(ProtocolError::InvalidDimensions);
        }
        let bytes = usize::try_from(self.width)
            .ok()
            .and_then(|w| {
                usize::try_from(self.height)
                    .ok()
                    .and_then(|h| w.checked_mul(h))
            })
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or(ProtocolError::FrameTooLarge {
                width: self.width,
                height: self.height,
            })?;
        if u32::try_from(bytes).is_err() {
            return Err(ProtocolError::FrameTooLarge {
                width: self.width,
                height: self.height,
            });
        }
        Ok(bytes)
    }

    /// Reads one request; a clean EOF before any byte returns `Ok(None)`.
    pub fn read_from<R: Read>(reader: &mut R) -> Result<Option<Self>, ProtocolError> {
        let mut buf = [0u8; FRAME_REQ_LEN];
        let mut read = 0usize;
        while read < FRAME_REQ_LEN {
            match reader.read(&mut buf[read..]) {
                Ok(0) if read == 0 => return Ok(None),
                Ok(0) => return Err(ProtocolError::UnexpectedEof),
                Ok(n) => read += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Some(Self::from_bytes(buf)))
    }

    pub fn write_to<W: Write>(self, writer: &mut W) -> Result<(), ProtocolError> {
        writer.write_all(&self.to_bytes())?;
        writer.flush()?;
        Ok(())
    }
}

/// Initial child-to-parent handshake frame with the chosen adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
}

impl Hello {
    pub fn write_to<W: Write>(&self, writer: &mut W) -> Result<(), ProtocolError> {
        let payload = serde_json::to_vec(self).map_err(|e| ProtocolError::Encode(e.to_string()))?;
        if payload.len() > MAX_HELLO_LEN {
            return Err(ProtocolError::HelloTooLarge {
                len: payload.len(),
                max: MAX_HELLO_LEN,
            });
        }
        let len = u32::try_from(payload.len()).map_err(|_| ProtocolError::HelloTooLarge {
            len: payload.len(),
            max: MAX_HELLO_LEN,
        })?;
        writer.write_all(&HELLO_MAGIC)?;
        writer.write_all(&len.to_le_bytes())?;
        writer.write_all(&payload)?;
        writer.flush()?;
        Ok(())
    }

    pub fn read_from<R: Read>(reader: &mut R) -> Result<Self, ProtocolError> {
        let mut header = [0u8; 8];
        read_exact(reader, &mut header)?;
        let mut magic = [0u8; 4];
        magic.copy_from_slice(&header[0..4]);
        if magic != HELLO_MAGIC {
            return Err(ProtocolError::BadMagic {
                kind: "hello",
                got: magic,
            });
        }
        let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if len > MAX_HELLO_LEN {
            return Err(ProtocolError::HelloTooLarge {
                len,
                max: MAX_HELLO_LEN,
            });
        }
        let mut payload = vec![0u8; len];
        read_exact(reader, &mut payload)?;
        serde_json::from_slice(&payload).map_err(|e| ProtocolError::Decode(e.to_string()))
    }
}

/// Writes a frame response: `XSB0` + little-endian length + tightly packed RGBA bytes.
pub fn write_frame<W: Write>(
    writer: &mut W,
    req: FrameReq,
    rgba: &[u8],
) -> Result<(), ProtocolError> {
    let expected = req.expected_len()?;
    if rgba.len() != expected {
        return Err(ProtocolError::PayloadSize {
            expected,
            got: rgba.len(),
        });
    }
    let len = u32::try_from(expected).map_err(|_| ProtocolError::FrameTooLarge {
        width: req.width,
        height: req.height,
    })?;
    writer.write_all(&FRAME_MAGIC)?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(rgba)?;
    writer.flush()?;
    Ok(())
}

/// Reads and validates one frame response. Never allocates or resyncs on mismatch.
pub fn read_frame<R: Read>(reader: &mut R, req: FrameReq) -> Result<Vec<u8>, ProtocolError> {
    let expected = req.expected_len()?;
    let mut header = [0u8; 8];
    read_exact(reader, &mut header)?;
    let mut magic = [0u8; 4];
    magic.copy_from_slice(&header[0..4]);
    if magic != FRAME_MAGIC {
        return Err(ProtocolError::BadMagic {
            kind: "frame",
            got: magic,
        });
    }
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if len != expected {
        return Err(ProtocolError::FrameLength {
            len,
            expected,
            width: req.width,
            height: req.height,
        });
    }
    let mut rgba = vec![0u8; expected];
    read_exact(reader, &mut rgba)?;
    Ok(rgba)
}

fn read_exact<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<(), ProtocolError> {
    match reader.read_exact(buf) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => Err(ProtocolError::UnexpectedEof),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn request_roundtrip_and_clean_eof() -> Result<(), Box<dyn std::error::Error>> {
        let req = FrameReq::new(1280, 720, 7);
        let mut wire = Vec::new();
        req.write_to(&mut wire)?;
        let mut cursor = Cursor::new(wire);
        assert_eq!(FrameReq::read_from(&mut cursor)?, Some(req));
        assert_eq!(FrameReq::read_from(&mut cursor)?, None);
        Ok(())
    }

    #[test]
    fn frame_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        let req = FrameReq::new(2, 2, 0);
        let rgba = vec![1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let mut wire = Vec::new();
        write_frame(&mut wire, req, &rgba)?;
        let mut cursor = Cursor::new(wire);
        assert_eq!(read_frame(&mut cursor, req)?, rgba);
        Ok(())
    }

    #[test]
    fn frame_length_mismatch_errors_before_allocating() -> Result<(), Box<dyn std::error::Error>> {
        let req = FrameReq::new(1, 1, 0);
        let mut wire = Vec::new();
        wire.extend_from_slice(&FRAME_MAGIC);
        wire.extend_from_slice(&u32::MAX.to_le_bytes());
        let mut cursor = Cursor::new(wire);
        let err = read_frame(&mut cursor, req);
        assert!(matches!(err, Err(ProtocolError::FrameLength { .. })));
        Ok(())
    }

    #[test]
    fn bad_magic_errors_without_resync() -> Result<(), Box<dyn std::error::Error>> {
        let req = FrameReq::new(1, 1, 0);
        let mut wire = Vec::new();
        wire.extend_from_slice(b"XXXX");
        wire.extend_from_slice(&4u32.to_le_bytes());
        wire.extend_from_slice(&[0, 0, 0, 0]);
        let mut cursor = Cursor::new(wire);
        assert!(matches!(
            read_frame(&mut cursor, req),
            Err(ProtocolError::BadMagic { .. })
        ));
        Ok(())
    }

    #[test]
    fn hello_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        let hello = Hello {
            name: "llvmpipe".into(),
            backend: "gl".into(),
            device_type: "Cpu".into(),
            driver: "Mesa".into(),
        };
        let mut wire = Vec::new();
        hello.write_to(&mut wire)?;
        let mut cursor = Cursor::new(wire);
        assert_eq!(Hello::read_from(&mut cursor)?, hello);
        Ok(())
    }
}
