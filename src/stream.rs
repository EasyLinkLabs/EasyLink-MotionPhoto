// SPDX-License-Identifier: Apache-2.0
//! Streaming Motion Photo and Live Photo operations for open, seekable files.
//!
//! Reads start at byte zero regardless of the current cursor. Use independent
//! output writers. Never overwrite, modify or truncate an input during a call.
//! The caller handles flushing, committing and removing partial outputs on
//! error. Media is copied in chunks. Only checked metadata is buffered.

mod heif;
mod jpeg;
mod video;

use crate::{apple, vendors, xmp, Profile};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    ops::Range,
};
use video::Clip;

type Internal<T> = Result<T, Box<dyn std::error::Error>>;
const BUFFER: usize = 128 * 1024;
const METADATA: u64 = 32 * 1024 * 1024;

fn length(input: &File) -> Internal<u64> {
    Ok(input.metadata()?.len())
}

// Exact reads catch short files. Check the open handles again after the
// operation to also catch truncation after the last read and common edits
// during a copy. This is a best-effort check, not a snapshot or file lock.
fn checked<T>(
    input: &mut File,
    mut video: Option<&mut File>,
    operation: impl FnOnce(&mut File, Option<&mut File>) -> Internal<T>,
) -> Result<T, String> {
    let stamp = |file: &File| -> std::io::Result<_> {
        let m = file.metadata()?;
        Ok((m.len(), m.modified().ok()))
    };
    let fingerprint = |file: &File, video: Option<&File>| -> Internal<_> {
        Ok((stamp(file)?, video.map(stamp).transpose()?))
    };
    (|| -> Internal<T> {
        let before = fingerprint(input, video.as_deref())?;
        let result = operation(input, video.as_deref_mut())?;
        if before != fingerprint(input, video.as_deref())? {
            return Err("Media changed during processing".into());
        }
        Ok(result)
    })()
    .map_err(|e| e.to_string())
}

fn read(input: &mut File, r: Range<u64>) -> Internal<Vec<u8>> {
    let len = r.end.checked_sub(r.start).ok_or("Invalid metadata range")?;
    if len > METADATA {
        return Err("Unsupported metadata table larger than 32 MiB".into());
    }
    let mut bytes = vec![0; len as usize];
    input.seek(SeekFrom::Start(r.start))?;
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn copy(input: &mut File, r: Range<u64>, out: &mut dyn Write) -> Internal<()> {
    let mut left = r
        .end
        .checked_sub(r.start)
        .ok_or("Overlapping media ranges")?;
    if left == 0 {
        return Ok(());
    }
    input.seek(SeekFrom::Start(r.start))?;
    let mut buf = vec![0; BUFFER];
    while left > 0 {
        let count = left.min(BUFFER as u64) as usize;
        input.read_exact(&mut buf[..count])?;
        out.write_all(&buf[..count])?;
        left -= count as u64;
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct BoxHeader {
    start: u64,
    body: u64,
    end: u64,
    kind: [u8; 4],
    open: bool,
}
fn atom(input: &mut File, start: u64, end: u64) -> Internal<Option<BoxHeader>> {
    if end.saturating_sub(start) < 8 {
        return Ok(None);
    }
    input.seek(SeekFrom::Start(start))?;
    let mut word = [0; 8];
    input.read_exact(&mut word)?;
    let kind = word[4..].try_into()?;
    let size = u32::from_be_bytes(word[..4].try_into()?);
    let (header, len) = match size {
        0 => (8, end - start),
        1 if end - start >= 16 => {
            input.read_exact(&mut word)?;
            (16, u64::from_be_bytes(word))
        }
        n => (8, u64::from(n)),
    };
    Ok((header <= len && len <= end - start).then(|| BoxHeader {
        start,
        body: start + header,
        end: start + len,
        kind,
        open: size == 0,
    }))
}

// Edits are expressed in original coordinates. Each untouched byte is
// copied once even when adding both Apple and Android metadata.
#[derive(Default)]
struct Edits(Vec<(Range<u64>, Vec<u8>)>);
impl Edits {
    fn replace(&mut self, range: Range<u64>, data: Vec<u8>) {
        self.0.push((range, data));
    }
    fn adjusted(&self, pos: u64) -> Internal<u64> {
        let mut value = pos;
        for (r, data) in &self.0 {
            if r.end <= pos {
                value = value
                    .checked_sub(r.end - r.start)
                    .and_then(|v| v.checked_add(data.len() as u64))
                    .ok_or("Invalid edited file offset")?;
            }
        }
        Ok(value)
    }
    fn write(mut self, input: &mut File, r: Range<u64>, out: &mut dyn Write) -> Internal<u64> {
        let mut pos = r.start;
        let size = self
            .adjusted(r.end)?
            .checked_sub(r.start)
            .ok_or("Invalid output size")?;
        self.0.sort_by_key(|(r, _)| (r.start, r.end));
        for (span, data) in self.0 {
            if span.start < pos || span.end > r.end {
                return Err("Conflicting metadata ranges".into());
            }
            copy(input, pos..span.start, out)?;
            out.write_all(&data)?;
            pos = span.end;
        }
        copy(input, pos..r.end, out)?;
        Ok(size)
    }
}

/// Verified embedded movie range. Offsets are absolute and the end is exclusive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Motion {
    pub video: Range<u64>,
    pub still_end: u64,
    pub timestamp_us: Option<u64>,
    pub format: String,
    /// Targets whose required tags and envelope match the verified movie.
    /// A detected profile name alone is insufficient for lossless passthrough.
    pub direct_targets: &'static [&'static str],
}

/// A standalone movie has a video MIME type and no embedded motion descriptor.
/// On a still, the identifier belongs to the image, not an embedded movie.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Info {
    pub still_extension: Option<&'static str>,
    pub gain_map: bool,
    pub identifier: Option<String>,
    pub timestamp_us: Option<u64>,
    pub video_mime: Option<&'static str>,
    pub motion: Option<Motion>,
    pub audio: crate::audio::Audio,
}

enum Still {
    Jpeg(jpeg::Image),
    Heif(heif::Image),
}

impl Still {
    fn read(input: &mut File) -> Internal<Option<Self>> {
        let size = length(input)?;
        let head = read(input, 0..size.min(12))?;
        if head.starts_with(b"\xff\xd8") {
            return Ok(jpeg::Image::read(input, size)?.map(Self::Jpeg));
        }
        if head.get(4..8) == Some(b"ftyp") {
            return Ok(heif::Image::read(input, size)?.map(Self::Heif));
        }
        Ok(None)
    }
    fn info(&self) -> Info {
        match self {
            Self::Jpeg(image) => Info {
                still_extension: Some("jpg"),
                gain_map: image.gain.is_some(),
                identifier: image.exif.as_deref().and_then(apple::still::tiff_id),
                ..Info::default()
            },
            Self::Heif(image) => Info {
                still_extension: Some(if image.mime == "image/avif" {
                    "avif"
                } else {
                    "heic"
                }),
                gain_map: image.gain_map,
                identifier: image.exif.as_deref().and_then(|item| {
                    apple::still::tiff_id(&item[apple::still::item_offset(item)?..])
                }),
                ..Info::default()
            },
        }
    }
    fn end(&self) -> u64 {
        match self {
            Self::Jpeg(i) => i.end,
            Self::Heif(i) => i.end,
        }
    }
    fn hints(&self) -> xmp::Hints {
        xmp::hints(match self {
            Self::Jpeg(i) => i.xmp.as_deref(),
            Self::Heif(i) => i.xmp.as_deref(),
        })
    }
    fn write(
        &self,
        input: &mut File,
        meta: Option<&xmp::Metadata>,
        id: Option<&str>,
        out: &mut dyn Write,
    ) -> Internal<u64> {
        match self {
            Self::Jpeg(i) => i.write(input, meta, id, out),
            Self::Heif(i) => i.write(input, meta, id, out),
        }
    }
}

/// Inspect a still, Motion Photo or standalone movie, including Apple markers.
pub fn inspect(input: &mut File) -> Result<Info, String> {
    checked(input, None, |input, _| inspect_inner(input))
}
fn inspect_inner(input: &mut File) -> Internal<Info> {
    let size = length(input)?;
    if let Some(still) = Still::read(input)? {
        let mut info = still.info();
        if let Some((motion, clip)) = video::embedded(input, &still, size)? {
            info.timestamp_us = motion.timestamp_us;
            info.video_mime = Some(clip.mime);
            info.audio = crate::audio::inspect(&clip.index);
            info.motion = Some(motion);
        }
        return Ok(info);
    }
    if let Some(clip) = Clip::read(input, 0..size, false)?.filter(|c| c.range.end == size) {
        return Ok(Info {
            identifier: clip.id(),
            audio: crate::audio::inspect(&clip.index),
            timestamp_us: clip.time(input)?,
            video_mime: Some(clip.mime),
            ..Info::default()
        });
    }
    Ok(Info::default())
}

struct Source {
    still: Still,
    clip: Clip,
    timestamp: Option<u64>,
}
impl Source {
    fn read(input: &mut File, video: Option<&mut File>, timestamp: Option<u64>) -> Internal<Self> {
        let still = Still::read(input)?.ok_or("Expected a JPEG, HEIC or AVIF still")?;
        let (clip, time) = if let Some(file) = video {
            let size = length(file)?;
            let clip = Clip::read(file, 0..size, false)?
                .filter(|c| c.range.end == size)
                .ok_or("Expected a complete MP4/MOV with a video track and media data")?;
            let time = clip.time(file)?;
            (clip, time)
        } else {
            let (motion, clip) =
                video::embedded(input, &still, length(input)?)?.ok_or("No embedded movie found")?;
            (clip, motion.timestamp_us)
        };
        Ok(Self {
            still,
            clip,
            timestamp: timestamp.or(time),
        })
    }
}

/// Recover a clean still and the unmodified movie without vendor envelopes.
pub fn extract(
    input: &mut File,
    still_out: &mut dyn Write,
    video_out: &mut dyn Write,
) -> Result<(), String> {
    checked(input, None, |input, _| {
        let source = Source::read(input, None, None)?;
        source.still.write(input, None, None, still_out)?;
        copy(input, source.clip.range, video_out)
    })
}

/// Copy only the validated video. Supply None to use the embedded movie.
pub fn preview(
    input: &mut File,
    video: Option<&mut File>,
    out: &mut dyn Write,
) -> Result<(), String> {
    checked(input, video, |input, mut video| {
        let source = Source::read(input, video.as_deref_mut(), None)?;
        copy(video.unwrap_or(input), source.clip.range, out)
    })
}

/// Package a still and a separate or embedded (None) movie. Timestamp
/// precedence is explicit override, then the movie marker or embedded XMP.
pub fn pack(
    input: &mut File,
    video: Option<&mut File>,
    timestamp_us: Option<u64>,
    target: &str,
    out: &mut dyn Write,
) -> Result<(), String> {
    checked(input, video, |input, mut video| {
        let Source {
            still,
            clip,
            timestamp,
        } = Source::read(input, video.as_deref_mut(), timestamp_us)?;
        if timestamp.is_some_and(|t| t > i64::MAX as u64) {
            return Err("Timestamp exceeds the XMP signed long range".into());
        }
        let heif = matches!(still, Still::Heif(_));
        let profile = Profile::from_target(target, heif)?;
        let len = clip.range.end - clip.range.start;
        let prefix = if profile == Profile::Samsung && !heif {
            vendors::SEF_PREFIX
        } else {
            &[]
        };
        let mut suffix = match profile {
            Profile::Vivo if !clip.vivo => vendors::vivo()?,
            Profile::Samsung => vendors::samsung(heif.then_some(0), len)?,
            Profile::Huawei => vendors::huawei(len, timestamp),
            _ => Vec::new(),
        };
        let video_len = len
            .checked_add(suffix.len() as u64)
            .ok_or("Motion length overflow")?;
        let header = if video_len > u64::from(u32::MAX) - 8 {
            16
        } else {
            8
        };
        let metadata = xmp::Metadata {
            profile,
            video_len,
            video_mime: clip.mime,
            padding: if heif { header } else { prefix.len() },
            timestamp,
            added_uuid: profile == Profile::Vivo && !suffix.is_empty(),
        };
        if clip.last.open && !suffix.is_empty() && profile != Profile::Huawei {
            return Err("Cannot append a camera trailer after an open-ended movie box".into());
        }
        let still_len = still.write(input, Some(&metadata), None, out)?;
        if heif {
            if header == 8 {
                out.write_all(&((video_len + 8) as u32).to_be_bytes())?;
                out.write_all(b"mpvd")?;
            } else {
                out.write_all(b"\0\0\0\x01mpvd")?;
                out.write_all(&(video_len + 16).to_be_bytes())?;
            }
            if profile == Profile::Samsung {
                suffix = vendors::samsung(Some(still_len + header as u64), len)?;
            }
        }
        out.write_all(prefix)?;
        copy(video.unwrap_or(input), clip.range, out)?;
        out.write_all(&suffix)?;
        Ok(())
    })
}

/// Produce a JPEG/HEIC and QuickTime pair. A supplied marker is authoritative.
/// Use None for video when the still already includes a movie.
pub fn pair(
    input: &mut File,
    video: Option<&mut File>,
    timestamp_us: Option<u64>,
    still_out: &mut dyn Write,
    video_out: &mut dyn Write,
) -> Result<(), String> {
    checked(input, video, |input, mut video| {
        let Source {
            still,
            clip,
            timestamp,
        } = Source::read(input, video.as_deref_mut(), timestamp_us)?;
        let info = still.info();
        if info.still_extension == Some("avif") {
            return Err("Apple Live Photos require JPEG or HEIC".into());
        }
        let id = apple::choose_id(info.identifier.as_ref(), clip.id().as_ref())?;
        let insert = info.identifier.is_none().then_some(id.as_str());
        still.write(input, None, insert, still_out)?;
        clip.pair(video.unwrap_or(input), &id, timestamp, video_out)
    })
}
