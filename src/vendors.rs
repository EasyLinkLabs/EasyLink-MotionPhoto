// SPDX-License-Identifier: Apache-2.0
//! Observed compatibility envelopes. Lengths and offsets are recomputed for
//! each file. No device serial numbers or capture telemetry are synthesized.
use crate::iso::{atom, Atom};

pub(crate) const SEF_PREFIX: &[u8] = b"\0\x000\x0a\x10\0\0\0MotionPhoto_Data";
pub(crate) const VIVO_ID: &[u8] = b"vivoMediaExtInfovivo";
pub(crate) const VIVO_END: &[u8] = b"\xff\xff\xff\xff\x1b\x2a\x39\x48\x57\x66\x75\x84\x93\xa2\xb3";

pub(crate) fn samsung(start: Option<u64>, len: u64) -> Result<Vec<u8>, String> {
    let bound = "Samsung trailer exceeds 32-bit length";
    let mut out = Vec::new();
    let data_size = if let Some(start) = start {
        // HEIC SEF carries a reference to the movie inside mpvd.
        out.extend_from_slice(SEF_PREFIX);
        out.extend_from_slice(b"mpv2");
        out.extend_from_slice(&u32::try_from(start).map_err(|_| bound)?.to_be_bytes());
        out.extend_from_slice(&u32::try_from(len).map_err(|_| bound)?.to_be_bytes());
        out.len() as u64
    } else {
        SEF_PREFIX.len() as u64 + len
    };
    let version = b"\0\x001\x0a\x13\0\0\0MotionPhoto_Versionmpv3";
    out.extend_from_slice(version);
    out.extend_from_slice(b"SEFH");
    out.extend_from_slice(&107u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    for (key, back, size) in [
        (0x0a300000u32, data_size + version.len() as u64, data_size),
        (0x0a310000, version.len() as u64, version.len() as u64),
    ] {
        out.extend_from_slice(&key.to_le_bytes());
        out.extend_from_slice(&u32::try_from(back).map_err(|_| bound)?.to_le_bytes());
        out.extend_from_slice(&u32::try_from(size).map_err(|_| bound)?.to_le_bytes());
    }
    out.extend_from_slice(&36u32.to_le_bytes());
    out.extend_from_slice(b"SEFT");
    if start.is_some() {
        atom(b"sefd", &out).ok_or_else(|| bound.into())
    } else {
        Ok(out)
    }
}

const END_RECORD: &[u8] = &[0, 0, 0, 9, 5, 0, 0, 0, 0];

pub(crate) fn huawei(length: u64, time: Option<u64>) -> Vec<u8> {
    // End-of-record entry and its size. The final 40 bytes are excluded
    // from the LIVE_ backward offset. Only milliseconds fit in this tag.
    let mut aux = END_RECORD.to_vec();
    // The auxiliary length includes its own four-byte field.
    aux.extend_from_slice(&((END_RECORD.len() + 4) as u32).to_be_bytes());
    aux.extend_from_slice(b"v3_f31_c            ");
    let offset = length + aux.len() as u64;
    let ms = time.unwrap_or_default() / 1000;
    aux.extend_from_slice(
        format!("{:<20}{:<20}", format!("0:{ms}"), format!("LIVE_{offset}")).as_bytes(),
    );
    aux
}

#[derive(Clone, Copy)]
pub(crate) struct Live {
    pub start: u64,
    pub end: u64,
    pub time: Option<u64>,
}

pub(crate) fn live_tail(d: &[u8], size: u64) -> Option<Live> {
    let str_at = |n: usize| {
        std::str::from_utf8(d.get(d.len().checked_sub(n)?..)?.get(..20)?)
            .ok()
            .map(|s| s.trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace()))
    };
    let n = str_at(20)?.strip_prefix("LIVE_")?.parse::<u64>().ok()?;
    let start = size.checked_sub(40)?.checked_sub(n)?;
    let time = str_at(40)?
        .split_once(':')
        .and_then(|(_, s)| s.parse::<u64>().ok())
        .and_then(|v| v.checked_mul(1000));
    // The v3 camera record stores the size of the auxiliary records
    // immediately before its 20-byte version field. A short envelope
    // contains just the time and backward offset. Both use fixed fields.
    let end = if str_at(60) == Some("v3_f31_c") {
        let p = d.len().checked_sub(64)?;
        let records = u32::from_be_bytes(d[p..p + 4].try_into().ok()?);
        let records = match records {
            // EasyLink 0.12.3 counted only the final record.
            9 if d[..p].ends_with(END_RECORD) => 13,
            n if n >= 13 => n,
            _ => return None,
        };
        size.checked_sub(60)?.checked_sub(u64::from(records))?
    } else {
        size.checked_sub(40)?
    };
    (start < end).then_some(Live { start, end, time })
}

const SHARING_ID: &str = "motionphoto0000000easy_share";

/// JSON key order can differ across builds. Check the sharing record's
/// fixed identifier and terminator independently of serializer settings.
pub(crate) fn sharing_uuid(record: &[u8]) -> bool {
    record
        .strip_suffix(VIVO_END)
        .is_some_and(|body| body.ends_with(SHARING_ID.as_bytes()))
}

pub(crate) fn vivo() -> Result<Vec<u8>, String> {
    let id = SHARING_ID;
    let json = serde_json::json!({
        "com.vivo.gallery.livePhoto.otherPhone.MotionRotationOffset": 0,
        "com.vivo.gallery.livePhoto.otherPhone.MotionRotationCheck": 1,
        "com.android.camera.livephoto": id,
        "version": 2200
    })
    .to_string();
    let mut value = VIVO_ID.to_vec();
    value.extend_from_slice(json.as_bytes());
    value.extend_from_slice(&(json.len() as u32).to_be_bytes());
    value.extend_from_slice(b"cameralbum!");
    value.extend_from_slice(&((4 + id.len() + VIVO_END.len()) as u32).to_be_bytes());
    value.extend_from_slice(id.as_bytes());
    value.extend_from_slice(VIVO_END);
    atom(b"uuid", &value).ok_or_else(|| "Cannot store vivo UUID".into())
}

pub(crate) fn vivo_footer(video: &[u8]) -> Option<usize> {
    if !video.ends_with(VIVO_END) {
        return None;
    }
    let mut pos = 0;
    while pos < video.len() {
        let a = Atom::read(video, pos)?;
        if a.end == video.len() && a.kind == *b"uuid" && a.bytes(video).starts_with(VIVO_ID) {
            return Some(a.start);
        }
        pos = a.end;
    }
    None
}
