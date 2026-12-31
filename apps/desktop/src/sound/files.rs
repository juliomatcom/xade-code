//! The sounds that come with the system and the user's own, found by name in its sound folders,
//! and a reader for the uncompressed AIFF and WAV files they are.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The longest file offered or played: past it, it is music, not a notification.
const LONGEST_SECONDS: usize = 10;
/// The largest file read: `LONGEST_SECONDS` of 32-bit stereo at 192 kHz fits.
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const EXTENSIONS: [&str; 3] = ["aiff", "aif", "wav"];

/// Mono samples from -1 to 1.
#[derive(Debug, PartialEq)]
pub(super) struct Clip {
    pub rate: u32,
    pub samples: Vec<f32>,
}

/// Where sounds live, the user's own first: a name there wins over the system's.
fn folders() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        dirs::home_dir()
            .map(|home| home.join("Library/Sounds"))
            .into_iter()
            .chain(["/Library/Sounds", "/System/Library/Sounds"].map(PathBuf::from))
            .collect()
    } else if cfg!(windows) {
        std::env::var_os("SystemRoot")
            .map(|root| Path::new(&root).join("Media"))
            .into_iter()
            .collect()
    } else {
        dirs::data_dir()
            .map(|data| data.join("sounds"))
            .into_iter()
            .chain([PathBuf::from("/usr/share/sounds")])
            .collect()
    }
}

/// Whether `name` can only mean a file inside a sound folder, never a path out of it.
pub(super) fn is_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':'])
        && !name.contains(char::is_control)
}

/// The names of the sounds that can play, in alphabetical order. Reads every file, so never on
/// a frame.
pub fn names() -> Vec<String> {
    names_in(&folders())
}

fn names_in(folders: &[PathBuf]) -> Vec<String> {
    let mut found = BTreeMap::new();
    for entry in folders
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .flatten()
    {
        let path = entry.path();
        let known = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)));
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !known || !is_name(name) {
            continue;
        }
        match read(&path) {
            Ok(_) => {
                found
                    .entry(name.to_lowercase())
                    .or_insert_with(|| name.to_string());
            }
            Err(error) => tracing::debug!(name, %error, "sound file left out"),
        }
    }
    found.into_values().collect()
}

/// The sound called `name`.
pub(super) fn load(name: &str) -> Result<Clip, String> {
    load_from(&folders(), name)
}

fn load_from(folders: &[PathBuf], name: &str) -> Result<Clip, String> {
    if !is_name(name) {
        return Err("it is not the name of a sound".into());
    }
    let path = folders
        .iter()
        .flat_map(|folder| EXTENSIONS.map(|e| folder.join(format!("{name}.{e}"))))
        .find(|path| path.is_file())
        .ok_or("no sound folder has it")?;
    read(&path)
}

fn read(path: &Path) -> Result<Clip, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    // A pipe or a device would never end.
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("it is not a file".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("it is too large".into());
    }
    decode(&bytes)
}

/// How the samples of a file are written.
#[derive(Clone, Copy)]
struct Layout {
    channels: usize,
    rate: u32,
    /// Bytes of one sample of one channel.
    width: usize,
    little_endian: bool,
    float: bool,
    /// 8-bit WAV counts from 0 up, with silence in the middle.
    unsigned: bool,
}

fn decode(bytes: &[u8]) -> Result<Clip, String> {
    let (layout, data) = match (bytes.get(..4), bytes.get(8..12)) {
        (Some(b"RIFF"), Some(b"WAVE")) => wav(bytes),
        (Some(b"FORM"), Some(b"AIFF")) => aiff(bytes, false),
        (Some(b"FORM"), Some(b"AIFC")) => aiff(bytes, true),
        _ => None,
    }
    .ok_or("it is not an uncompressed AIFF or WAV file")?;
    let frame = layout.channels * layout.width;
    if frame == 0 || !(4_000..=192_000).contains(&layout.rate) {
        return Err("its format makes no sense".into());
    }
    if data.len() / frame > LONGEST_SECONDS * layout.rate as usize {
        return Err(format!("it is longer than {LONGEST_SECONDS} seconds"));
    }
    let samples: Vec<f32> = data
        .chunks_exact(frame)
        .map(|frame| {
            let sum: f32 = frame
                .chunks_exact(layout.width)
                .map(|s| sample(s, layout))
                .sum();
            sum / layout.channels as f32
        })
        .collect();
    if samples.iter().all(|s| s.abs() < 0.001) {
        return Err("it is silent".into());
    }
    Ok(Clip {
        rate: layout.rate,
        samples,
    })
}

/// One sample of at most 4 bytes, as a number from -1 to 1.
fn sample(bytes: &[u8], layout: Layout) -> f32 {
    let mut word = [0_u8; 4];
    // The most significant byte goes first, whatever the width.
    if layout.little_endian {
        word.iter_mut()
            .zip(bytes.iter().rev())
            .for_each(|(w, b)| *w = *b);
    } else {
        word.iter_mut().zip(bytes).for_each(|(w, b)| *w = *b);
    }
    if layout.float {
        let value = f32::from_bits(u32::from_be_bytes(word));
        return if value.is_finite() {
            value.clamp(-1.0, 1.0)
        } else {
            0.0
        };
    }
    if layout.unsigned {
        word[0] ^= 0x80;
    }
    i32::from_be_bytes(word) as f32 / 2_147_483_648.0
}

/// The body of the chunk `id`. A body cut short by the end of the file gives what is there.
fn chunk<'a>(bytes: &'a [u8], id: &[u8; 4], little_endian: bool) -> Option<&'a [u8]> {
    let mut rest = bytes.get(12..)?;
    loop {
        let size: [u8; 4] = rest.get(4..8)?.try_into().ok()?;
        let size = if little_endian {
            u32::from_le_bytes(size)
        } else {
            u32::from_be_bytes(size)
        } as usize;
        let body = rest.get(8..)?;
        if rest.starts_with(id) {
            return Some(&body[..size.min(body.len())]);
        }
        // Chunks start on even bytes.
        rest = body.get(size.checked_add(size % 2)?..)?;
    }
}

fn wav(bytes: &[u8]) -> Option<(Layout, &[u8])> {
    let format = chunk(bytes, b"fmt ", true)?;
    let short = |at: usize| Some(u16::from_le_bytes(format.get(at..at + 2)?.try_into().ok()?));
    // An "extensible" header keeps the real kind of samples further on.
    let kind = match short(0)? {
        0xFFFE => short(24)?,
        kind => kind,
    };
    let bits = short(14)?;
    let float = match (kind, bits) {
        (1, 8 | 16 | 24 | 32) => false,
        (3, 32) => true,
        _ => return None,
    };
    let layout = Layout {
        channels: short(2)?.into(),
        rate: u32::from_le_bytes(format.get(4..8)?.try_into().ok()?),
        width: usize::from(bits / 8),
        little_endian: true,
        float,
        unsigned: bits == 8,
    };
    Some((layout, chunk(bytes, b"data", true)?))
}

fn aiff(bytes: &[u8], compressed: bool) -> Option<(Layout, &[u8])> {
    let common = chunk(bytes, b"COMM", false)?;
    let short = |at: usize| Some(u16::from_be_bytes(common.get(at..at + 2)?.try_into().ok()?));
    let bits = short(6)?;
    let (little_endian, float) = match compressed.then(|| common.get(18..22)) {
        None => (false, false),
        Some(kind) => match kind? {
            b"NONE" | b"twos" => (false, false),
            b"sowt" => (true, false),
            b"fl32" | b"FL32" => (false, true),
            _ => return None,
        },
    };
    if !(1..=32).contains(&bits) || (float && bits != 32) {
        return None;
    }
    let sound = chunk(bytes, b"SSND", false)?;
    let offset = u32::from_be_bytes(sound.get(..4)?.try_into().ok()?) as usize;
    let layout = Layout {
        channels: short(0)?.into(),
        rate: extended(common.get(8..18)?)?,
        width: usize::from(bits.div_ceil(8)),
        little_endian,
        float,
        unsigned: false,
    };
    Some((layout, sound.get(offset.checked_add(8)?..)?))
}

/// The whole part of an 80-bit float, as AIFF writes its sample rate.
fn extended(bytes: &[u8]) -> Option<u32> {
    let exponent = u16::from_be_bytes(bytes.get(..2)?.try_into().ok()?);
    let mantissa = u64::from_be_bytes(bytes.get(2..10)?.try_into().ok()?);
    let shift = 63_u32.checked_sub(u32::from(exponent).checked_sub(16_383)?)?;
    u32::try_from(mantissa >> shift).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two stereo frames in 16 bits, both ways round: half up on one side only, then full down.
    const FRAMES: [i16; 4] = [16_384, 0, -32_768, -32_768];
    const HEARD: [f32; 2] = [0.25, -1.0];

    fn wav_file(kind: u16, bits: u16, data: &[u8]) -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WAVE".to_vec();
        // An odd chunk first: its padding byte must be skipped.
        out.extend(b"LIST\x03\0\0\0abc\0");
        out.extend(b"fmt \x10\0\0\0");
        out.extend(kind.to_le_bytes());
        out.extend(2_u16.to_le_bytes());
        out.extend(44_100_u32.to_le_bytes());
        out.extend([0; 6]);
        out.extend(bits.to_le_bytes());
        out.extend(b"data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    fn aiff_file(form: &[u8; 4], compression: &[u8], bits: u16, data: &[u8]) -> Vec<u8> {
        let mut out = b"FORM\0\0\0\0".to_vec();
        out.extend(form);
        out.extend(b"COMM");
        out.extend((18 + compression.len() as u32).to_be_bytes());
        out.extend(2_u16.to_be_bytes());
        out.extend(2_u32.to_be_bytes());
        out.extend(bits.to_be_bytes());
        // 48000 as an 80-bit float.
        out.extend([0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]);
        out.extend(compression);
        out.extend(b"SSND");
        out.extend((8 + data.len() as u32).to_be_bytes());
        out.extend([0; 8]);
        out.extend(data);
        out
    }

    fn close(clip: Result<Clip, String>, rate: u32) {
        let clip = clip.unwrap();
        assert_eq!((clip.rate, clip.samples.len()), (rate, HEARD.len()));
        for (got, want) in clip.samples.iter().zip(HEARD) {
            assert!((got - want).abs() < 0.01, "{:?}", clip.samples);
        }
    }

    #[test]
    fn every_uncompressed_kind_reads_the_same() {
        let le: Vec<u8> = FRAMES.iter().flat_map(|s| s.to_le_bytes()).collect();
        let be: Vec<u8> = FRAMES.iter().flat_map(|s| s.to_be_bytes()).collect();
        let wide: Vec<u8> = be.chunks(2).flat_map(|s| [s[0], s[1], 0]).collect();
        let floats: Vec<u8> = [0.5_f32, 0.0, -1.0, -1.0]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        close(decode(&wav_file(1, 16, &le)), 44_100);
        close(decode(&wav_file(1, 8, &[192, 128, 0, 0])), 44_100);
        close(decode(&wav_file(3, 32, &floats)), 44_100);
        close(decode(&aiff_file(b"AIFF", b"", 16, &be)), 48_000);
        close(decode(&aiff_file(b"AIFF", b"", 24, &wide)), 48_000);
        close(decode(&aiff_file(b"AIFC", b"NONE\0\0", 16, &be)), 48_000);
        close(decode(&aiff_file(b"AIFC", b"sowt\0\0", 16, &le)), 48_000);
    }

    #[test]
    fn a_broken_file_is_an_error_wherever_it_is_cut() {
        let data: Vec<u8> = FRAMES.iter().flat_map(|s| s.to_be_bytes()).collect();
        for whole in [
            wav_file(1, 16, &data),
            aiff_file(b"AIFF", b"", 16, &data),
            aiff_file(b"AIFC", b"sowt\0\0", 16, &data),
        ] {
            assert!(decode(&whole).is_ok());
            // Cut inside the samples it plays what is there; before them it cannot.
            for end in 0..whole.len() - data.len() {
                assert!(decode(&whole[..end]).is_err(), "cut at {end}");
            }
        }
        assert!(decode(&aiff_file(b"AIFC", b"ima4\0\0", 16, &data)).is_err());
        assert!(decode(&wav_file(85, 16, &data)).is_err(), "MP3 in a WAV");
        assert!(decode(&wav_file(1, 16, &[0; 8])).is_err(), "silence");
        let long = vec![1; 44_100 * 4 * (LONGEST_SECONDS + 1)];
        assert!(decode(&wav_file(1, 16, &long)).is_err(), "a song");
    }

    #[test]
    fn a_name_finds_a_sound_and_never_leaves_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (own, system) = (dir.path().join("own"), dir.path().join("system"));
        for folder in [&own, &system] {
            std::fs::create_dir(folder).unwrap();
        }
        let good = wav_file(1, 16, &[0, 64, 0, 64]);
        for name in ["system/Glass.wav", "system/ping.wav", "own/Glass.wav"] {
            std::fs::write(dir.path().join(name), &good).unwrap();
        }
        std::fs::write(dir.path().join("outside.wav"), &good).unwrap();
        std::fs::write(system.join("Broken.aiff"), "FORM").unwrap();
        std::fs::write(system.join("notes.txt"), "text").unwrap();
        let folders = [own, system, dir.path().join("missing")];
        assert_eq!(names_in(&folders), ["Glass", "ping"]);
        assert!(load_from(&folders, "Glass").is_ok());
        for bad in ["Broken", "Nope", "../outside", "", ".hidden", "C:x"] {
            assert!(load_from(&folders, bad).is_err(), "{bad}");
        }
    }

    /// Reads the real sounds of this machine.
    #[test]
    #[ignore = "depends on the sounds this machine has"]
    fn the_sounds_of_this_machine_can_be_read() {
        let names = names();
        println!("{names:?}");
        assert!(!names.is_empty());
        for name in names {
            let clip = load(&name).unwrap();
            println!("{name}: {} samples at {}", clip.samples.len(), clip.rate);
        }
    }
}
