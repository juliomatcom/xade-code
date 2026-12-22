//! Binary stdin/stdout framing shared by the sandbox parent and child.

use std::io::{ErrorKind, Read, Write};

use serde::{Deserialize, Serialize};

pub const HELLO_MAGIC: [u8; 4] = *b"XSH0";
pub const INIT_SHADER_MAGIC: [u8; 4] = *b"XSI0";
pub const INIT_RESULT_MAGIC: [u8; 4] = *b"XSR0";
pub const FRAME_MAGIC: [u8; 4] = *b"XSB0";
pub const RUNTIME_ERROR_MAGIC: [u8; 4] = *b"XSE0";
pub const FRAME_REQ_MAGIC: [u8; 4] = *b"XSF0";

pub const MAX_FRAME_WIDTH: u32 = 1280;
pub const MAX_FRAME_HEIGHT: u32 = 720;
pub const MAX_SHADER_BYTES: usize = 256 * 1024;
pub const MAX_SLIDERS: usize = 16;
pub const MAX_STATE_DIM: u32 = 1024;
pub const MAX_ERROR_BYTES: usize = 64 * 1024;
const MAX_HELLO_BYTES: usize = 64 * 1024;
const INIT_SHADER_HEADER_LEN: usize = 18;
const FRAME_REQ_HEADER_LEN: usize = 32;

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
    #[error("dimensions {width}x{height} exceed maximum {max_width}x{max_height}")]
    DimensionsTooLarge {
        width: u32,
        height: u32,
        max_width: u32,
        max_height: u32,
    },
    #[error("frame payload size mismatch: expected {expected} bytes, got {got}")]
    PayloadSize { expected: usize, got: usize },
    #[error("shader source is {len} bytes; maximum is {max}")]
    ShaderTooLarge { len: usize, max: usize },
    #[error("too many sliders: {count} (maximum {max})")]
    SliderCountTooMany { count: usize, max: usize },
    #[error("expected {expected} slider values, got {got}")]
    SliderCountMismatch { expected: usize, got: usize },
    #[error("invalid boolean value for {field}")]
    InvalidBool { field: &'static str },
    #[error("reserved frame request bytes must be zero")]
    InvalidReserved,
    #[error("non-finite value for {field}")]
    NonFinite { field: &'static str },
    #[error("message payload is too large: {len} bytes (maximum {max})")]
    MessageTooLarge { len: usize, max: usize },
    #[error("hello payload is too large: {len} bytes (maximum {max})")]
    HelloTooLarge { len: usize, max: usize },
    #[error("hello encode failed: {0}")]
    Encode(String),
    #[error("hello decode failed: {0}")]
    Decode(String),
    #[error("invalid init result status: {0}")]
    InvalidInitStatus(u32),
    #[error("init result Ok must have an empty message")]
    InitOkNotEmpty,
    #[error("invalid UTF-8 in {what}")]
    InvalidUtf8 { what: &'static str },
    #[error("unexpected protocol message during {context}")]
    UnexpectedMessage { context: &'static str },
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
        if payload.len() > MAX_HELLO_BYTES {
            return Err(ProtocolError::HelloTooLarge {
                len: payload.len(),
                max: MAX_HELLO_BYTES,
            });
        }
        let len = u32::try_from(payload.len()).map_err(|_| ProtocolError::HelloTooLarge {
            len: payload.len(),
            max: MAX_HELLO_BYTES,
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
        if len > MAX_HELLO_BYTES {
            return Err(ProtocolError::HelloTooLarge {
                len,
                max: MAX_HELLO_BYTES,
            });
        }
        let mut payload = vec![0u8; len];
        read_exact(reader, &mut payload)?;
        serde_json::from_slice(&payload).map_err(|e| ProtocolError::Decode(e.to_string()))
    }
}

/// Parent-to-child shader initialization message (`XSI0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitShader {
    pub wgsl: String,
    pub state_width: u32,
    pub state_height: u32,
    pub has_simulate: bool,
    pub slider_count: u8,
}

impl InitShader {
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_dimensions(
            self.state_width,
            self.state_height,
            MAX_STATE_DIM,
            MAX_STATE_DIM,
        )?;
        validate_slider_count(usize::from(self.slider_count))?;
        validate_shader_len(self.wgsl.len())
    }
}

pub fn write_init_shader<W: Write>(writer: &mut W, init: &InitShader) -> Result<(), ProtocolError> {
    init.validate()?;
    let bytes = init.wgsl.as_bytes();
    let len = u32::try_from(bytes.len()).map_err(|_| ProtocolError::ShaderTooLarge {
        len: bytes.len(),
        max: MAX_SHADER_BYTES,
    })?;
    writer.write_all(&INIT_SHADER_MAGIC)?;
    writer.write_all(&init.state_width.to_le_bytes())?;
    writer.write_all(&init.state_height.to_le_bytes())?;
    writer.write_all(&[u8::from(init.has_simulate), init.slider_count])?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(bytes)?;
    writer.flush()?;
    Ok(())
}

pub fn read_init_shader<R: Read>(reader: &mut R) -> Result<Option<InitShader>, ProtocolError> {
    let mut header = [0u8; INIT_SHADER_HEADER_LEN];
    if !read_exact_or_eof(reader, &mut header)? {
        return Ok(None);
    }
    let mut magic = [0u8; 4];
    magic.copy_from_slice(&header[0..4]);
    if magic != INIT_SHADER_MAGIC {
        return Err(ProtocolError::BadMagic {
            kind: "init shader",
            got: magic,
        });
    }
    let state_width = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let state_height = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
    validate_dimensions(state_width, state_height, MAX_STATE_DIM, MAX_STATE_DIM)?;
    let has_simulate = match header[12] {
        0 => false,
        1 => true,
        _ => {
            return Err(ProtocolError::InvalidBool {
                field: "has_simulate",
            })
        }
    };
    let slider_count = header[13];
    validate_slider_count(usize::from(slider_count))?;
    let wgsl_len = u32::from_le_bytes([header[14], header[15], header[16], header[17]]) as usize;
    validate_shader_len(wgsl_len)?;
    let mut bytes = vec![0u8; wgsl_len];
    read_exact(reader, &mut bytes)?;
    let wgsl = String::from_utf8(bytes).map_err(|_| ProtocolError::InvalidUtf8 {
        what: "shader source",
    })?;
    Ok(Some(InitShader {
        wgsl,
        state_width,
        state_height,
        has_simulate,
        slider_count,
    }))
}

/// Child-to-parent shader initialization result (`XSR0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InitResult {
    Ok,
    Err(String),
}

pub fn write_init_result<W: Write>(
    writer: &mut W,
    result: &InitResult,
) -> Result<(), ProtocolError> {
    let (status, bytes): (u32, &[u8]) = match result {
        InitResult::Ok => (0, &[]),
        InitResult::Err(message) => (1, message.as_bytes()),
    };
    if bytes.len() > MAX_ERROR_BYTES {
        return Err(ProtocolError::MessageTooLarge {
            len: bytes.len(),
            max: MAX_ERROR_BYTES,
        });
    }
    let len = u32::try_from(bytes.len()).map_err(|_| ProtocolError::MessageTooLarge {
        len: bytes.len(),
        max: MAX_ERROR_BYTES,
    })?;
    writer.write_all(&INIT_RESULT_MAGIC)?;
    writer.write_all(&status.to_le_bytes())?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(bytes)?;
    writer.flush()?;
    Ok(())
}

pub fn read_init_result<R: Read>(reader: &mut R) -> Result<InitResult, ProtocolError> {
    let mut header = [0u8; 12];
    read_exact(reader, &mut header)?;
    let mut magic = [0u8; 4];
    magic.copy_from_slice(&header[0..4]);
    if magic != INIT_RESULT_MAGIC {
        return Err(ProtocolError::BadMagic {
            kind: "init result",
            got: magic,
        });
    }
    let status = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let len = u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as usize;
    match status {
        0 => {
            if len != 0 {
                return Err(ProtocolError::InitOkNotEmpty);
            }
            Ok(InitResult::Ok)
        }
        1 => {
            if len > MAX_ERROR_BYTES {
                return Err(ProtocolError::MessageTooLarge {
                    len,
                    max: MAX_ERROR_BYTES,
                });
            }
            let mut bytes = vec![0u8; len];
            read_exact(reader, &mut bytes)?;
            let message = String::from_utf8(bytes)
                .map_err(|_| ProtocolError::InvalidUtf8 { what: "init error" })?;
            Ok(InitResult::Err(message))
        }
        other => Err(ProtocolError::InvalidInitStatus(other)),
    }
}

/// Parent-to-child frame request (`XSF0`).
#[derive(Debug, Clone, PartialEq)]
pub struct FrameReq {
    pub width: u32,
    pub height: u32,
    pub dt: f32,
    pub time: f32,
    pub mouse_x: f32,
    pub mouse_y: f32,
    pub mouse_down: bool,
    pub sliders: Vec<f32>,
}

impl FrameReq {
    pub fn new(width: u32, height: u32, dt: f32, time: f32) -> Self {
        Self {
            width,
            height,
            dt,
            time,
            mouse_x: 0.0,
            mouse_y: 0.0,
            mouse_down: false,
            sliders: Vec::new(),
        }
    }

    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_frame_dimensions(self.width, self.height)?;
        validate_slider_count(self.sliders.len())?;
        validate_finite(self.dt, "dt")?;
        validate_finite(self.time, "time")?;
        validate_finite(self.mouse_x, "mouse_x")?;
        validate_finite(self.mouse_y, "mouse_y")?;
        for slider in &self.sliders {
            validate_finite(*slider, "slider")?;
        }
        Ok(())
    }

    /// Expected RGBA payload length, checked before allocating anything from the wire.
    pub fn expected_len(&self) -> Result<usize, ProtocolError> {
        expected_frame_len(self.width, self.height)
    }

    pub fn write_to<W: Write>(&self, writer: &mut W) -> Result<(), ProtocolError> {
        self.validate()?;
        let slider_count =
            u8::try_from(self.sliders.len()).map_err(|_| ProtocolError::SliderCountTooMany {
                count: self.sliders.len(),
                max: MAX_SLIDERS,
            })?;
        let mut header = [0u8; FRAME_REQ_HEADER_LEN];
        header[0..4].copy_from_slice(&FRAME_REQ_MAGIC);
        header[4..8].copy_from_slice(&self.width.to_le_bytes());
        header[8..12].copy_from_slice(&self.height.to_le_bytes());
        header[12..16].copy_from_slice(&self.dt.to_le_bytes());
        header[16..20].copy_from_slice(&self.time.to_le_bytes());
        header[20..24].copy_from_slice(&self.mouse_x.to_le_bytes());
        header[24..28].copy_from_slice(&self.mouse_y.to_le_bytes());
        header[28] = u8::from(self.mouse_down);
        header[29] = slider_count;
        writer.write_all(&header)?;
        for slider in &self.sliders {
            writer.write_all(&slider.to_le_bytes())?;
        }
        writer.flush()?;
        Ok(())
    }
}

/// Reads one frame request; a clean EOF before any byte returns `Ok(None)`.
pub fn read_frame_req<R: Read>(reader: &mut R) -> Result<Option<FrameReq>, ProtocolError> {
    let mut header = [0u8; FRAME_REQ_HEADER_LEN];
    if !read_exact_or_eof(reader, &mut header)? {
        return Ok(None);
    }
    let mut magic = [0u8; 4];
    magic.copy_from_slice(&header[0..4]);
    if magic != FRAME_REQ_MAGIC {
        return Err(ProtocolError::BadMagic {
            kind: "frame request",
            got: magic,
        });
    }
    let width = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let height = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
    let dt = f32::from_le_bytes([header[12], header[13], header[14], header[15]]);
    let time = f32::from_le_bytes([header[16], header[17], header[18], header[19]]);
    let mouse_x = f32::from_le_bytes([header[20], header[21], header[22], header[23]]);
    let mouse_y = f32::from_le_bytes([header[24], header[25], header[26], header[27]]);
    let mouse_down = match header[28] {
        0 => false,
        1 => true,
        _ => {
            return Err(ProtocolError::InvalidBool {
                field: "mouse_down",
            })
        }
    };
    let slider_count = usize::from(header[29]);
    let reserved = u16::from_le_bytes([header[30], header[31]]);
    validate_frame_dimensions(width, height)?;
    validate_slider_count(slider_count)?;
    validate_finite(dt, "dt")?;
    validate_finite(time, "time")?;
    validate_finite(mouse_x, "mouse_x")?;
    validate_finite(mouse_y, "mouse_y")?;
    if reserved != 0 {
        return Err(ProtocolError::InvalidReserved);
    }

    let mut sliders = Vec::with_capacity(slider_count);
    for _ in 0..slider_count {
        let mut bytes = [0u8; 4];
        read_exact(reader, &mut bytes)?;
        let value = f32::from_le_bytes(bytes);
        validate_finite(value, "slider")?;
        sliders.push(value);
    }
    Ok(Some(FrameReq {
        width,
        height,
        dt,
        time,
        mouse_x,
        mouse_y,
        mouse_down,
        sliders,
    }))
}

/// Child-to-parent reply to a frame request: either RGBA or a runtime error.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameResponse {
    Frame(Vec<u8>),
    RuntimeError(String),
}

pub fn write_frame<W: Write>(
    writer: &mut W,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), ProtocolError> {
    let expected = expected_frame_len(width, height)?;
    if rgba.len() != expected {
        return Err(ProtocolError::PayloadSize {
            expected,
            got: rgba.len(),
        });
    }
    let len =
        u32::try_from(expected).map_err(|_| ProtocolError::FrameTooLarge { width, height })?;
    writer.write_all(&FRAME_MAGIC)?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(rgba)?;
    writer.flush()?;
    Ok(())
}

/// Reads one frame response. Never allocates or resyncs on magic/length mismatch.
pub fn read_frame_response<R: Read>(
    reader: &mut R,
    width: u32,
    height: u32,
) -> Result<FrameResponse, ProtocolError> {
    let expected = expected_frame_len(width, height)?;
    let mut header = [0u8; 8];
    read_exact(reader, &mut header)?;
    let mut magic = [0u8; 4];
    magic.copy_from_slice(&header[0..4]);
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if magic == FRAME_MAGIC {
        if len != expected {
            return Err(ProtocolError::FrameLength {
                len,
                expected,
                width,
                height,
            });
        }
        let mut rgba = vec![0u8; expected];
        read_exact(reader, &mut rgba)?;
        return Ok(FrameResponse::Frame(rgba));
    }
    if magic == RUNTIME_ERROR_MAGIC {
        if len > MAX_ERROR_BYTES {
            return Err(ProtocolError::MessageTooLarge {
                len,
                max: MAX_ERROR_BYTES,
            });
        }
        let mut bytes = vec![0u8; len];
        read_exact(reader, &mut bytes)?;
        let message = String::from_utf8(bytes).map_err(|_| ProtocolError::InvalidUtf8 {
            what: "runtime error",
        })?;
        return Ok(FrameResponse::RuntimeError(message));
    }
    Err(ProtocolError::BadMagic {
        kind: "frame response",
        got: magic,
    })
}

pub fn write_runtime_error<W: Write>(writer: &mut W, message: &str) -> Result<(), ProtocolError> {
    write_text_message(writer, RUNTIME_ERROR_MAGIC, message.as_bytes())
}

pub fn read_runtime_error<R: Read>(reader: &mut R) -> Result<String, ProtocolError> {
    read_text_message(reader, RUNTIME_ERROR_MAGIC, "runtime error")
}

pub fn validate_frame_dimensions(width: u32, height: u32) -> Result<(), ProtocolError> {
    validate_dimensions(width, height, MAX_FRAME_WIDTH, MAX_FRAME_HEIGHT)
}

pub fn validate_slider_count(count: usize) -> Result<(), ProtocolError> {
    if count > MAX_SLIDERS {
        return Err(ProtocolError::SliderCountTooMany {
            count,
            max: MAX_SLIDERS,
        });
    }
    Ok(())
}

pub fn validate_shader_len(len: usize) -> Result<(), ProtocolError> {
    if len > MAX_SHADER_BYTES {
        return Err(ProtocolError::ShaderTooLarge {
            len,
            max: MAX_SHADER_BYTES,
        });
    }
    Ok(())
}

fn validate_dimensions(
    width: u32,
    height: u32,
    max_width: u32,
    max_height: u32,
) -> Result<(), ProtocolError> {
    if width == 0 || height == 0 {
        return Err(ProtocolError::InvalidDimensions);
    }
    if width > max_width || height > max_height {
        return Err(ProtocolError::DimensionsTooLarge {
            width,
            height,
            max_width,
            max_height,
        });
    }
    Ok(())
}

fn validate_finite(value: f32, field: &'static str) -> Result<(), ProtocolError> {
    if !value.is_finite() {
        return Err(ProtocolError::NonFinite { field });
    }
    Ok(())
}

fn expected_frame_len(width: u32, height: u32) -> Result<usize, ProtocolError> {
    validate_frame_dimensions(width, height)?;
    let bytes = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(ProtocolError::FrameTooLarge { width, height })?;
    if u32::try_from(bytes).is_err() {
        return Err(ProtocolError::FrameTooLarge { width, height });
    }
    Ok(bytes)
}

fn write_text_message<W: Write>(
    writer: &mut W,
    magic: [u8; 4],
    bytes: &[u8],
) -> Result<(), ProtocolError> {
    if bytes.len() > MAX_ERROR_BYTES {
        return Err(ProtocolError::MessageTooLarge {
            len: bytes.len(),
            max: MAX_ERROR_BYTES,
        });
    }
    let len = u32::try_from(bytes.len()).map_err(|_| ProtocolError::MessageTooLarge {
        len: bytes.len(),
        max: MAX_ERROR_BYTES,
    })?;
    writer.write_all(&magic)?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(bytes)?;
    writer.flush()?;
    Ok(())
}

fn read_text_message<R: Read>(
    reader: &mut R,
    magic: [u8; 4],
    kind: &'static str,
) -> Result<String, ProtocolError> {
    let mut header = [0u8; 8];
    read_exact(reader, &mut header)?;
    let mut got = [0u8; 4];
    got.copy_from_slice(&header[0..4]);
    if got != magic {
        return Err(ProtocolError::BadMagic { kind, got });
    }
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if len > MAX_ERROR_BYTES {
        return Err(ProtocolError::MessageTooLarge {
            len,
            max: MAX_ERROR_BYTES,
        });
    }
    let mut bytes = vec![0u8; len];
    read_exact(reader, &mut bytes)?;
    String::from_utf8(bytes).map_err(|_| ProtocolError::InvalidUtf8 { what: kind })
}

fn read_exact<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<(), ProtocolError> {
    match reader.read_exact(buf) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => Err(ProtocolError::UnexpectedEof),
        Err(e) => Err(e.into()),
    }
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<bool, ProtocolError> {
    let mut read = 0usize;
    while read < buf.len() {
        match reader.read(&mut buf[read..]) {
            Ok(0) if read == 0 => return Ok(false),
            Ok(0) => return Err(ProtocolError::UnexpectedEof),
            Ok(n) => read += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn sample_init() -> InitShader {
        InitShader {
            wgsl: "fn image(pixel: vec2f) -> vec4f { return vec4f(pixel, 0.0, 1.0); }".to_owned(),
            state_width: 256,
            state_height: 256,
            has_simulate: false,
            slider_count: 0,
        }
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

    #[test]
    fn init_shader_roundtrip_and_bounds() -> Result<(), Box<dyn std::error::Error>> {
        let mut init = sample_init();
        init.wgsl.push_str("\n// padding");
        let mut wire = Vec::new();
        write_init_shader(&mut wire, &init)?;
        let mut cursor = Cursor::new(wire);
        assert_eq!(read_init_shader(&mut cursor)?, Some(init.clone()));
        assert_eq!(read_init_shader(&mut cursor)?, None);

        let mut too_big = init.clone();
        too_big.wgsl = "x".repeat(MAX_SHADER_BYTES + 1);
        assert!(matches!(
            write_init_shader(&mut Vec::new(), &too_big),
            Err(ProtocolError::ShaderTooLarge { .. })
        ));
        let mut bad_dims = init.clone();
        bad_dims.state_width = 1025;
        assert!(matches!(
            write_init_shader(&mut Vec::new(), &bad_dims),
            Err(ProtocolError::DimensionsTooLarge { .. })
        ));
        let mut too_many = init;
        too_many.slider_count = (MAX_SLIDERS + 1) as u8;
        assert!(matches!(
            write_init_shader(&mut Vec::new(), &too_many),
            Err(ProtocolError::SliderCountTooMany { .. })
        ));
        Ok(())
    }

    #[test]
    fn init_result_roundtrip_and_bounds() -> Result<(), Box<dyn std::error::Error>> {
        let mut wire = Vec::new();
        write_init_result(&mut wire, &InitResult::Ok)?;
        write_init_result(&mut wire, &InitResult::Err("line 3: bad".into()))?;
        let mut cursor = Cursor::new(wire);
        assert_eq!(read_init_result(&mut cursor)?, InitResult::Ok);
        assert_eq!(
            read_init_result(&mut cursor)?,
            InitResult::Err("line 3: bad".into())
        );

        let mut huge = Vec::new();
        huge.extend_from_slice(&INIT_RESULT_MAGIC);
        huge.extend_from_slice(&1u32.to_le_bytes());
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            read_init_result(&mut Cursor::new(huge)),
            Err(ProtocolError::MessageTooLarge { .. })
        ));
        let mut bad_status = Vec::new();
        bad_status.extend_from_slice(&INIT_RESULT_MAGIC);
        bad_status.extend_from_slice(&7u32.to_le_bytes());
        bad_status.extend_from_slice(&0u32.to_le_bytes());
        assert!(matches!(
            read_init_result(&mut Cursor::new(bad_status)),
            Err(ProtocolError::InvalidInitStatus(7))
        ));
        Ok(())
    }

    #[test]
    fn frame_request_roundtrip_and_bounds() -> Result<(), Box<dyn std::error::Error>> {
        let req = FrameReq {
            width: 320,
            height: 180,
            dt: 1.0 / 60.0,
            time: 1.5,
            mouse_x: 12.0,
            mouse_y: 34.0,
            mouse_down: true,
            sliders: vec![0.5, 1.25],
        };
        let mut wire = Vec::new();
        req.write_to(&mut wire)?;
        let mut cursor = Cursor::new(wire);
        assert_eq!(read_frame_req(&mut cursor)?, Some(req));
        assert_eq!(read_frame_req(&mut cursor)?, None);

        let mut bad_width = FrameReq::new(1281, 720, 0.0, 0.0);
        bad_width.sliders = Vec::new();
        assert!(matches!(
            bad_width.write_to(&mut Vec::new()),
            Err(ProtocolError::DimensionsTooLarge { .. })
        ));
        let zero = FrameReq::new(0, 720, 0.0, 0.0);
        assert!(matches!(
            zero.write_to(&mut Vec::new()),
            Err(ProtocolError::InvalidDimensions)
        ));
        let mut too_many = FrameReq::new(32, 32, 0.0, 0.0);
        too_many.sliders = vec![0.0; MAX_SLIDERS + 1];
        assert!(matches!(
            too_many.write_to(&mut Vec::new()),
            Err(ProtocolError::SliderCountTooMany { .. })
        ));
        let mut nan = FrameReq::new(32, 32, f32::NAN, 0.0);
        nan.sliders.clear();
        assert!(matches!(
            nan.write_to(&mut Vec::new()),
            Err(ProtocolError::NonFinite { .. })
        ));

        let mut bad_header = [0u8; FRAME_REQ_HEADER_LEN];
        bad_header[0..4].copy_from_slice(&FRAME_REQ_MAGIC);
        bad_header[4..8].copy_from_slice(&1u32.to_le_bytes());
        bad_header[8..12].copy_from_slice(&1u32.to_le_bytes());
        bad_header[29] = (MAX_SLIDERS + 1) as u8;
        assert!(matches!(
            read_frame_req(&mut Cursor::new(bad_header.to_vec())),
            Err(ProtocolError::SliderCountTooMany { .. })
        ));

        let mut nan_header = [0u8; FRAME_REQ_HEADER_LEN];
        nan_header[0..4].copy_from_slice(&FRAME_REQ_MAGIC);
        nan_header[4..8].copy_from_slice(&1u32.to_le_bytes());
        nan_header[8..12].copy_from_slice(&1u32.to_le_bytes());
        nan_header[12..16].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(matches!(
            read_frame_req(&mut Cursor::new(nan_header.to_vec())),
            Err(ProtocolError::NonFinite { field: "dt" })
        ));
        Ok(())
    }

    #[test]
    fn frame_response_roundtrip_and_bad_length() -> Result<(), Box<dyn std::error::Error>> {
        let mut wire = Vec::new();
        write_frame(&mut wire, 2, 1, &[1, 2, 3, 4, 5, 6, 7, 8])?;
        let mut cursor = Cursor::new(wire);
        assert_eq!(
            read_frame_response(&mut cursor, 2, 1)?,
            FrameResponse::Frame(vec![1, 2, 3, 4, 5, 6, 7, 8])
        );

        let mut bad = Vec::new();
        bad.extend_from_slice(&FRAME_MAGIC);
        bad.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            read_frame_response(&mut Cursor::new(bad), 1, 1),
            Err(ProtocolError::FrameLength { .. })
        ));
        let mut bad_magic = Vec::new();
        bad_magic.extend_from_slice(b"XXXX");
        bad_magic.extend_from_slice(&4u32.to_le_bytes());
        bad_magic.extend_from_slice(&[0, 0, 0, 0]);
        assert!(matches!(
            read_frame_response(&mut Cursor::new(bad_magic), 1, 1),
            Err(ProtocolError::BadMagic { .. })
        ));
        Ok(())
    }

    #[test]
    fn runtime_error_roundtrip_and_bounds() -> Result<(), Box<dyn std::error::Error>> {
        let mut wire = Vec::new();
        write_runtime_error(&mut wire, "device lost")?;
        let mut cursor = Cursor::new(wire);
        assert_eq!(read_runtime_error(&mut cursor)?, "device lost");

        let mut huge = Vec::new();
        huge.extend_from_slice(&RUNTIME_ERROR_MAGIC);
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            read_runtime_error(&mut Cursor::new(huge)),
            Err(ProtocolError::MessageTooLarge { .. })
        ));
        let mut wire = Vec::new();
        write_runtime_error(&mut wire, "shader failed")?;
        let mut cursor = Cursor::new(wire);
        assert_eq!(
            read_frame_response(&mut cursor, 2, 2)?,
            FrameResponse::RuntimeError("shader failed".into())
        );
        Ok(())
    }
}
