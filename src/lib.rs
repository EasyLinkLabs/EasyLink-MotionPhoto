// SPDX-License-Identifier: Apache-2.0
//! File-backed and in-memory Motion Photo inspection, extraction and assembly.
//!
//! Use [stream] to process large files with bounded working memory.
//! Media streams are kept compressed. Inspection checks container structure,
//! not the decodability of each video frame.
pub mod apple;
pub mod audio;
mod heic;
mod iso;
mod jpeg;
pub mod stream;
mod vendors;
mod xmp;

use memchr::memmem;
use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Motion {
    /// The complete movie excluding separate camera trailers.
    pub video: Range<usize>,
    /// End of the still resource before camera padding or the motion wrapper.
    pub still_end: usize,
    /// Presentation time of the still frame. A sentinel -1 is reported as None.
    pub timestamp_us: Option<u64>,
    /// Observed container profile, not an assertion about the camera's make.
    pub format: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Profile {
    Google,
    Legacy,
    Samsung,
    Vivo,
    Oplus,
    Huawei,
}
impl Profile {
    fn from_target(target: &str, heif: bool) -> Result<Self, String> {
        match target.to_ascii_lowercase().as_str() {
            "google" | "pixel" | "android" => Ok(Self::Google),
            "xiaomi" => Ok(Self::Legacy),
            "samsung" => Ok(Self::Samsung),
            "vivo" => Ok(Self::Vivo),
            "oppo" | "oneplus" | "oplus" => Ok(Self::Oplus),
            // Newer Honor galleries accept standard Motion Photo JPEGs.
            // Keep LIVE_ for HEIF and as an explicit Huawei fallback.
            "honor" if !heif => Ok(Self::Google),
            "huawei" | "honor" => Ok(Self::Huawei),
            _ => Err(format!("Unsupported motion target {target:?}")),
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Legacy => "microvideo",
            Self::Samsung => "samsung",
            Self::Vivo => "vivo",
            Self::Oplus => "oplus",
            Self::Huawei => "huawei",
        }
    }
}

/// Extension of a supported still or Motion Photo container without a dot.
pub fn still_extension(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\xff\xd8\xff") {
        return Some("jpg");
    }
    match heic::mime(data)? {
        "image/avif" => Some("avif"),
        _ => Some("heic"),
    }
}

/// MIME type of a structurally recognized MP4 or QuickTime movie.
pub fn video_mime(data: &[u8]) -> Option<&'static str> {
    if iso::movie(data)? != data.len() {
        return None;
    }
    let brand = iso::Atom::read(data, 0)?.bytes(data).get(..4)?;
    Some(if brand == b"qt  " {
        "video/quicktime"
    } else {
        "video/mp4"
    })
}

/// Recognize a JPEG gain-map image or HEIF gain-map item/property.
pub fn has_gain_map(data: &[u8]) -> bool {
    if let Some(image) = jpeg::Layout::parse(data) {
        return image.gain.is_some()
            || xmp::hints(image.xmp(data))
                .gain
                .is_some_and(|len| len > 0 && (image.end - image.primary) as u64 == len);
    }
    if heic::mime(data).is_none() {
        return false;
    }
    let Some(top) = iso::atoms(data, 0, data.len()) else {
        return false;
    };
    top.iter().filter(|b| b.kind == *b"meta").any(|m| {
        [
            b"urn:com:apple:photo:2020:aux:hdrgainmap".as_slice(),
            b"tmap",
        ]
        .iter()
        .any(|tag| memmem::find(m.bytes(data), tag).is_some())
    })
}

/// Validate a JPEG or HEIF image and locate its embedded MP4/MOV movie.
///
/// A camera tag, filename, lone ftyp signature or sidecar identifier alone
/// cannot establish that a movie is present.
pub fn inspect(data: &[u8]) -> Option<Motion> {
    let (end, start, packet) = if let Some(image) = jpeg::Layout::parse(data) {
        if image.end == data.len() {
            return None;
        }
        (image.end, None, image.xmp(data))
    } else {
        heic::mime(data)?;
        let top = iso::atoms(data, 0, data.len())?;
        let mpvd = top.last()?;
        if mpvd.kind != *b"mpvd"
            || data[mpvd.start..mpvd.start + 4] == [0; 4]
            || !top.iter().any(|a| a.kind == *b"meta")
        {
            return None;
        }
        (mpvd.start, Some(mpvd.body), heic::xmp(&data[..mpvd.start]))
    };
    let hints = xmp::hints(packet);
    if hints.disabled {
        return None;
    }
    let live = vendors::live_tail(data, data.len() as u64);
    let mut candidates = Vec::new();
    if let Some(start) = start {
        candidates.push(start);
    } else {
        if let Some(p) = hints
            .length
            .and_then(|n| data.len().checked_sub(usize::try_from(n).ok()?))
        {
            candidates.push(p);
        }
        if let Some(v) = live {
            candidates.push(v.start as usize);
        }
        candidates.push(end);
        // Pixel debug records and SEF fields can sit between EOI and the
        // movie. Limit recovery work on data with many accidental matches.
        for p in memmem::find_iter(&data[end..], b"ftyp").take(12) {
            if p >= 4 {
                let offset = end + p - 4;
                if hints.declared
                    || live.is_some()
                    || data[end..offset].ends_with(b"MotionPhoto_Data")
                {
                    candidates.push(offset);
                }
            }
        }
    }
    for p in candidates {
        if p < end {
            continue;
        }
        let limit = live
            .filter(|v| v.start == p as u64)
            .map_or(data.len(), |v| v.end as usize);
        let bytes = data.get(p..limit)?;
        let Some(length) = iso::movie(bytes) else {
            continue;
        };
        let mut profile = hints.profile.unwrap_or(Profile::Google);
        let mut time = hints.time;
        let mut size = length;
        if data[end..p].ends_with(b"MotionPhoto_Data") || bytes[length..].ends_with(b"SEFT") {
            profile = Profile::Samsung;
        } else if let Some(v) = live {
            if v.start != p as u64 {
                continue;
            }
            profile = Profile::Huawei;
            if !hints.declared {
                time = v.time;
            }
        } else if let Some(footer) = vendors::vivo_footer(&bytes[..length]) {
            if !hints.declared && hints.profile.is_none() {
                profile = Profile::Vivo;
            }
            if profile == Profile::Vivo
                && hints.added_uuid
                && vendors::sharing_uuid(&bytes[footer..length])
            {
                size = footer;
            }
        }
        let format = if !hints.declared && profile == Profile::Google {
            if start.is_some() {
                "mpvd"
            } else {
                "jpeg+video"
            }
        } else {
            profile.label()
        };
        return Some(Motion {
            video: p..p + size,
            still_end: end,
            timestamp_us: time,
            format: format.to_owned(),
        });
    }
    None
}

fn edit(still: &[u8], metadata: Option<&xmp::Metadata>) -> Result<Vec<u8>, String> {
    if let Some(image) = jpeg::Layout::parse(still) {
        let packet = image.xmp(still);
        if packet.is_none() && metadata.is_none() {
            return Ok(still[..image.end].to_vec());
        }
        let extra = (image.end - image.primary) as u64;
        let gain = image
            .gain
            .map(|n| n as u64)
            .or_else(|| xmp::hints(packet).gain.filter(|n| *n > 0 && *n == extra));
        let xml = xmp::rewrite(packet, "image/jpeg", gain, metadata)?;
        image.write(still, &xml)
    } else {
        let mime = heic::mime(still).ok_or("Expected a complete JPEG, HEIC or AVIF still")?;
        let packet = heic::xmp(still);
        if packet.is_none() && metadata.is_none() {
            return Ok(still.to_vec());
        }
        let xml = xmp::rewrite(packet, mime, None, metadata)?;
        heic::set_xmp(still, xml.as_bytes())
    }
}

/// Recover a still, including a contiguous JPEG gain map, without active
/// motion declarations. Reject stale ranges supplied for a different file.
pub fn extract_still(data: &[u8], motion: &Motion) -> Result<Vec<u8>, String> {
    if inspect(data).as_ref() != Some(motion) {
        return Err("Motion descriptor does not match this resource".into());
    }
    edit(&data[..motion.still_end], None)
}

/// Package a JPEG, HEIC or AVIF and a complete MP4/MOV without transcoding.
/// Existing motion data is replaced. Targets are google, xiaomi, samsung,
/// vivo, oppo, oneplus, huawei and honor.
pub fn pack(
    still: &[u8],
    video: &[u8],
    timestamp_us: Option<u64>,
    target: &str,
) -> Result<Vec<u8>, String> {
    if timestamp_us.is_some_and(|n| n > i64::MAX as u64) {
        return Err("Timestamp exceeds the XMP signed long range".into());
    }
    let mime =
        video_mime(video).ok_or("Expected a complete MP4/MOV with a video track and media data")?;
    let still = if let Some(m) = inspect(still) {
        &still[..m.still_end]
    } else {
        still
    };
    let heif = heic::mime(still).is_some();
    let profile = Profile::from_target(target, heif)?;
    let prefix = if profile == Profile::Samsung && !heif {
        vendors::SEF_PREFIX
    } else {
        &[]
    };
    let mut suffix = match profile {
        Profile::Vivo if vendors::vivo_footer(video).is_none() => vendors::vivo()?,
        Profile::Samsung => vendors::samsung(heif.then_some(0), video.len() as u64)?,
        Profile::Huawei => vendors::huawei(video.len() as u64, timestamp_us),
        _ => Vec::new(),
    };
    let metadata = xmp::Metadata {
        profile,
        video_len: (video.len() + suffix.len()) as u64,
        video_mime: mime,
        padding: if heif { 8 } else { prefix.len() },
        timestamp: timestamp_us,
        added_uuid: profile == Profile::Vivo && !suffix.is_empty(),
    };
    let mut out = edit(still, Some(&metadata))?;
    if heif {
        let length =
            u32::try_from(8 + metadata.video_len).map_err(|_| "Movie too large for mpvd")?;
        out.extend_from_slice(&length.to_be_bytes());
        out.extend_from_slice(b"mpvd");
        if profile == Profile::Samsung {
            suffix = vendors::samsung(Some(out.len() as u64), video.len() as u64)?;
        }
    }
    out.extend_from_slice(prefix);
    out.extend_from_slice(video);
    out.extend(suffix);
    if inspect(&out).and_then(|m| out.get(m.video)) != Some(video) {
        return Err("The assembled photo failed container validation".into());
    }
    Ok(out)
}
