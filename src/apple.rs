// SPDX-License-Identifier: Apache-2.0
//! Pair JPEG/HEIC stills with QuickTime media using Apple content identifiers.
//! No image, audio or video samples are decoded or transcoded.

pub(crate) mod movie;
pub(crate) mod still;

use uuid::Uuid;

fn content_id(raw: &[u8]) -> Option<String> {
    let bytes = raw.strip_suffix(&[0]).unwrap_or(raw);
    if !(5..=255).contains(&bytes.len()) || !bytes.iter().all(u8::is_ascii_graphic) {
        return None;
    }
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

/// Make a matched still and movie. Preserve existing identifiers and timed
/// markers. Without a marker, round the requested time to a movie tick
/// (default midpoint) and clamp to the last presentable tick.
pub fn pair(
    still: &[u8],
    video: &[u8],
    timestamp_us: Option<u64>,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    if crate::jpeg::Layout::parse(still).is_none() && crate::heic::mime(still) != Some("image/heic")
    {
        return Err("Expected a JPEG or HEIC still".into());
    }
    let photo_id = still::identifier(still);
    let movie_id = movie::identifier(video);
    let id = choose_id(photo_id.as_ref(), movie_id.as_ref())?;
    let mov = movie::write(video, &id, timestamp_us)
        .ok_or("Invalid or unsupported movie or timed metadata layout")?;
    let photo = if photo_id.is_some() {
        still.to_vec()
    } else {
        still::write(still, &id)?
    };
    if still::identifier(&photo).as_ref() != Some(&id)
        || movie::identifier(&mov).as_ref() != Some(&id)
        || movie::timestamp_us(&mov).is_none()
    {
        return Err("Unable to verify Apple Live Photo resources".into());
    }
    Ok((photo, mov))
}

/// Read a content identifier from a JPEG/HEIC still or a QuickTime movie.
pub fn identifier(data: &[u8]) -> Option<String> {
    if data.starts_with(b"\xff\xd8") || crate::heic::mime(data).is_some() {
        still::identifier(data)
    } else {
        movie::identifier(data)
    }
}

/// Get the presentation time of the still-image marker in microseconds.
pub fn timestamp_us(video: &[u8]) -> Option<u64> {
    movie::timestamp_us(video)
}

pub(crate) fn choose_id(
    photo_id: Option<&String>,
    movie_id: Option<&String>,
) -> Result<String, String> {
    Ok(match (photo_id, movie_id) {
        (Some(a), Some(b)) if a != b => return Err("Conflicting Apple content identifiers".into()),
        (Some(value), _) | (_, Some(value)) => value.clone(),
        _ => Uuid::new_v4().to_string().to_ascii_uppercase(),
    })
}
