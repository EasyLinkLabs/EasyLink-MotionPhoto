// SPDX-License-Identifier: Apache-2.0
//! QuickTime movie-level mdta and timed mebx metadata are separate formats.
use crate::iso::{atom, atoms, movie, Atom};

const ID: &[u8] = b"com.apple.quicktime.content.identifier";
const STILL: &[u8] = b"com.apple.quicktime.still-image-time";
const MICROS: u64 = 1_000_000;

fn u32_at(b: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(p..)?.get(..4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], p: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(p..)?.get(..8)?.try_into().ok()?))
}
fn words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|n| n.to_be_bytes()).collect()
}
fn children(d: &[u8], parent: Atom) -> Option<Vec<Atom>> {
    atoms(d, parent.body, parent.end)
}
fn find(items: &[Atom], key: &[u8; 4]) -> Option<Atom> {
    items.iter().copied().find(|a| a.kind == *key)
}
fn child(d: &[u8], p: Atom, k: &[u8; 4]) -> Option<Atom> {
    find(&children(d, p)?, k)
}
fn moov(d: &[u8]) -> Option<Atom> {
    find(&atoms(d, 0, d.len())?, b"moov")
}

// Unlike QuickTime, an ISO meta FullBox starts with a version + flags.
fn metadata(d: &[u8], m: Atom) -> Option<Vec<Atom>> {
    let skip = if m.bytes(d).starts_with(&[0; 4]) {
        4
    } else {
        0
    };
    let fields = atoms(d, m.body + skip, m.end)?;
    (find(&fields, b"hdlr")?.bytes(d).get(8..12)? == b"mdta").then_some(fields)
}

fn keys(d: &[u8], field: Atom) -> Option<Vec<Atom>> {
    let count = u32_at(field.bytes(d), 4)?;
    let entries = atoms(d, field.body + 8, field.end)?;
    (entries.len() == count as usize).then_some(entries)
}

fn read_id(d: &[u8], meta: Atom) -> Option<String> {
    let fields = metadata(d, meta)?;
    let entries = keys(d, find(&fields, b"keys")?)?;
    let index = entries
        .iter()
        .position(|k| k.kind == *b"mdta" && k.bytes(d) == ID)?;
    let item = child(
        d,
        find(&fields, b"ilst")?,
        &((index as u32) + 1).to_be_bytes(),
    )?;
    let value = child(d, item, b"data")?.bytes(d);
    if u32_at(value, 0)? != 1 {
        return None;
    }
    super::content_id(value.get(8..)?)
}

pub(crate) fn identifier(d: &[u8]) -> Option<String> {
    let m = moov(d)?;
    child(d, m, b"meta")
        .and_then(|meta| read_id(d, meta))
        .or_else(|| read_id(d, child(d, child(d, m, b"udta")?, b"meta")?))
}

// Extend the current key table at the end to retain all existing item indices.
fn insert_id(d: &[u8], meta: Option<Atom>, id: &str) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    let mut names = Vec::new();
    let mut items = Vec::new();
    let mut count = 0;
    if let Some(existing) = meta {
        let fields = metadata(d, existing)?;
        for f in fields {
            match &f.kind {
                b"keys" => {
                    let entries = keys(d, f)?;
                    if entries
                        .iter()
                        .any(|k| k.kind == *b"mdta" && k.bytes(d) == ID)
                    {
                        return None;
                    }
                    count = entries.len() as u32;
                    names.extend_from_slice(&f.bytes(d)[8..]);
                }
                b"ilst" => items.extend_from_slice(f.bytes(d)),
                _ => body.extend_from_slice(&d[f.start..f.end]),
            }
        }
    } else {
        body.extend(atom(b"hdlr", &[&[0; 8][..], b"mdta", &[0; 14]].concat())?);
    }
    let index = count + 1;
    names.extend(atom(b"mdta", ID)?);
    body.extend(atom(b"keys", &[words(&[0, index]), names].concat())?);
    let value = atom(b"data", &[&words(&[1, 0])[..], id.as_bytes()].concat())?;
    items.extend(atom(&index.to_be_bytes(), &value)?);
    body.extend(atom(b"ilst", &items)?);
    atom(b"meta", &body)
}

fn movie_clock(mvhd: &[u8]) -> Option<(u32, u64)> {
    let (scale, duration) = match mvhd.first()? {
        0 => (u32_at(mvhd, 12)?, u32_at(mvhd, 16)? as u64),
        1 => (u32_at(mvhd, 20)?, u64_at(mvhd, 24)?),
        _ => return None,
    };
    (scale != 0 && duration > 0).then_some((scale, duration))
}

// We only claim the first sample of a dedicated metadata track. Validate
// the key description and the corresponding value in mdat, never free data.
fn marker_table(d: &[u8], trak: Atom) -> Option<(Atom, [u8; 4])> {
    let mdia = child(d, trak, b"mdia")?;
    if child(d, mdia, b"hdlr")?.bytes(d).get(8..12)? != b"meta" {
        return None;
    }
    let table = child(d, child(d, mdia, b"minf")?, b"stbl")?;
    let stsd = child(d, table, b"stsd")?;
    let mebx = find(&atoms(d, stsd.body + 8, stsd.end)?, b"mebx")?;
    let defs = find(&atoms(d, mebx.body + 8, mebx.end)?, b"keys")?;
    for def in children(d, defs)? {
        let Some(key) = child(d, def, b"keyd") else {
            continue;
        };
        if key.bytes(d).strip_prefix(b"mdta") == Some(STILL) {
            return Some((table, def.kind));
        }
    }
    None
}

fn sample_range(d: &[u8], table: Atom) -> Option<std::ops::Range<u64>> {
    let size = child(d, table, b"stsz")?.bytes(d);
    if u32_at(size, 8)? != 1 {
        return None;
    }
    let length = match u32_at(size, 4)? {
        0 => u32_at(size, 12)?,
        n => n,
    };
    let start = if let Some(offsets) = child(d, table, b"stco") {
        u32_at(offsets.bytes(d), 8)? as u64
    } else {
        u64_at(child(d, table, b"co64")?.bytes(d), 8)?
    };
    Some(start..start.checked_add(length as u64)?)
}

pub(crate) fn sample_matches(sample: &[u8], key: [u8; 4]) -> Option<()> {
    let value = find(&atoms(sample, 0, sample.len())?, &key)?;
    (value.bytes(sample).len() == 1).then_some(())
}

fn start_ticks(d: &[u8], trak: Atom) -> Option<u64> {
    let Some(edts) = child(d, trak, b"edts") else {
        return Some(0);
    };
    let edits = child(d, edts, b"elst")?.bytes(d);
    let mut start = 0u64;
    let mut data = edits.get(8..)?;
    for _ in 0..u32_at(edits, 4)? {
        let (duration, media, step) = match edits[0] {
            0 => (u32_at(data, 0)? as u64, u32_at(data, 4)? as i32 as i64, 12),
            1 => (u64_at(data, 0)?, u64_at(data, 8)? as i64, 20),
            _ => return None,
        };
        data = data.get(step..)?;
        match media {
            -1 => start = start.checked_add(duration)?,
            0 => return Some(start),
            _ => return None,
        }
    }
    None
}

pub(super) fn timestamp_us(d: &[u8]) -> Option<u64> {
    let roots = atoms(d, 0, d.len())?;
    marker_time(d, |r, key| {
        if !roots
            .iter()
            .any(|a| a.kind == *b"mdat" && a.body as u64 <= r.start && a.end as u64 >= r.end)
        {
            return None;
        }
        sample_matches(
            d.get(usize::try_from(r.start).ok()?..usize::try_from(r.end).ok()?)?,
            key,
        )
    })
}

pub(crate) fn marker_time(
    d: &[u8],
    mut check: impl FnMut(std::ops::Range<u64>, [u8; 4]) -> Option<()>,
) -> Option<u64> {
    let m = moov(d)?;
    let (scale, duration) = movie_clock(child(d, m, b"mvhd")?.bytes(d))?;
    for t in children(d, m)?.into_iter().filter(|a| a.kind == *b"trak") {
        if let Some((table, key)) = marker_table(d, t) {
            check(sample_range(d, table)?, key)?;
            let start = start_ticks(d, t)?;
            if start >= duration {
                return None;
            }
            return u64::try_from(
                (start as u128 * MICROS as u128 + scale as u128 / 2) / scale as u128,
            )
            .ok();
        }
    }
    None
}

fn handler(category: &[u8; 4], handler: &[u8; 4], flags: u32, name: &[u8]) -> Option<Vec<u8>> {
    atom(
        b"hdlr",
        &[
            &[0; 4][..],
            category,
            handler,
            b"appl",
            &words(&[flags, 0]),
            &[name.len() as u8],
            name,
        ]
        .concat(),
    )
}

// One boxed signed-int8 item, local key #1. Its presentation timestamp,
// rather than the value of the int8, is the time of the still image.
fn marker_track(track: u32, video: u32, scale: u32, start: u32, offset: u64) -> Option<Vec<u8>> {
    let key = atom(b"keyd", &[&b"mdta"[..], STILL].concat())?;
    let datatype = atom(b"dtyp", &words(&[0, 65]))?;
    let entry = atom(&1u32.to_be_bytes(), &[key, datatype].concat())?;
    let mebx = atom(b"mebx", &[words(&[0, 1]), atom(b"keys", &entry)?].concat())?;
    let chunk = if let Ok(pos) = u32::try_from(offset) {
        atom(b"stco", &words(&[0, 1, pos]))?
    } else {
        atom(
            b"co64",
            &[&words(&[0, 1])[..], &offset.to_be_bytes()].concat(),
        )?
    };
    let table = atom(
        b"stbl",
        &[
            atom(b"stsd", &[words(&[0, 1]), mebx].concat())?,
            atom(b"stts", &words(&[0, 1, 1, 1]))?,
            atom(b"stsc", &words(&[0, 1, 1, 1, 1]))?,
            atom(b"stsz", &words(&[0, 9, 1]))?,
            chunk,
        ]
        .concat(),
    )?;
    let generic = atom(b"gmin", &words(&[0, 0x00408000, 0x80008000, 0]))?;
    let alias = atom(b"alis", &words(&[1]))?;
    let reference = atom(b"dref", &[words(&[0, 1]), alias].concat())?;
    let info = atom(
        b"minf",
        &[
            atom(b"gmhd", &generic)?,
            handler(b"dhlr", b"alis", 0, b"Data Handler")?,
            atom(b"dinf", &reference)?,
            table,
        ]
        .concat(),
    )?;
    let media = atom(
        b"mdia",
        &[
            atom(b"mdhd", &words(&[0, 0, 0, scale, 1, 0x55c40000]))?,
            handler(b"mhlr", b"meta", 1, b"Still Image Time")?,
            info,
        ]
        .concat(),
    )?;
    let edits = if start == 0 {
        words(&[0, 1, 1, 0, 0x10000])
    } else {
        words(&[0, 2, start, u32::MAX, 0x10000, 1, 0, 0x10000])
    };
    let header = words(&[
        15,
        0,
        0,
        track,
        0,
        start.checked_add(1)?,
        0,
        0,
        0,
        0,
        0x10000,
        0,
        0,
        0,
        0x10000,
        0,
        0,
        0,
        0x40000000,
        0,
        0,
    ]);
    atom(
        b"trak",
        &[
            atom(b"tkhd", &header)?,
            atom(b"edts", &atom(b"elst", &edits)?)?,
            atom(b"tref", &atom(b"cdsc", &words(&[video]))?)?,
            media,
        ]
        .concat(),
    )
}

fn new_track(
    d: &[u8],
    fields: &[Atom],
    mvhd: &mut [u8],
    offset: u64,
    time: Option<u64>,
) -> Option<Vec<u8>> {
    let (scale, duration) = movie_clock(mvhd)?;
    let mut video = None;
    let mut next = u32_at(mvhd, mvhd.len().checked_sub(4)?)?;
    for t in fields.iter().copied().filter(|t| t.kind == *b"trak") {
        let hdr = child(d, t, b"tkhd")?.bytes(d);
        let id = u32_at(
            hdr,
            match hdr.first()? {
                0 => 12,
                1 => 20,
                _ => return None,
            },
        )?;
        next = next.max(id.checked_add(1)?);
        let handler = child(d, child(d, t, b"mdia")?, b"hdlr")?.bytes(d);
        if handler.get(8..12)? == b"vide" {
            video.get_or_insert(id);
        }
        if marker_table(d, t).is_some() {
            return None;
        }
    }
    let pos = mvhd.len() - 4;
    mvhd[pos..].copy_from_slice(&next.checked_add(1)?.to_be_bytes());
    let ticks = time.map_or(duration as u128 / 2, |us| {
        (us as u128 * scale as u128 + (MICROS / 2) as u128) / MICROS as u128
    });
    let start = u32::try_from(ticks.min((duration - 1) as u128)).ok()?;
    marker_track(next, video?, scale, start, offset)
}

pub(super) fn write(d: &[u8], id: &str, time: Option<u64>) -> Option<Vec<u8>> {
    if movie(d)? != d.len() {
        return None;
    }
    let roots = atoms(d, 0, d.len())?;
    let m = find(&roots, b"moov")?;
    let ftyp = find(&roots, b"ftyp")?;
    let fields = children(d, m)?;
    if find(&roots, b"moof").is_some() || find(&fields, b"mvex").is_some() {
        return None;
    }
    let need_id = identifier(d).is_none();
    let need_track = timestamp_us(d).is_none();
    if !need_id && !need_track {
        return Some(d.to_vec());
    }

    // Leave all mdat bytes at their original addresses, including in
    // fast-start files with multiple tracks and interleaved chunks.
    let mut out = if m.end == d.len() {
        d[..m.start].to_vec()
    } else {
        let mut bytes = d.to_vec();
        bytes[m.start + 4..m.start + 8].copy_from_slice(b"free");
        bytes[m.body..m.end].fill(0);
        bytes
    };
    let last = *roots.last()?;
    if last.start < out.len() && u32_at(d, last.start)? == 0 {
        out[last.start..last.start + 4]
            .copy_from_slice(&u32::try_from(last.end - last.start).ok()?.to_be_bytes());
    }
    out[ftyp.body..ftyp.body + 4].copy_from_slice(b"qt  ");
    if ftyp.bytes(d).len() >= 12 {
        out[ftyp.body + 8..ftyp.body + 12].copy_from_slice(b"qt  ");
    }

    out.extend(trailer(
        &d[m.start..m.end],
        id,
        time,
        out.len() as u64,
        need_track,
    )?);
    Some(out)
}

/// Build only the new timed sample and movie index. All existing media
/// addresses stay relative to the start of the movie, even when embedded.
pub(crate) fn trailer(
    d: &[u8],
    id: &str,
    time: Option<u64>,
    prefix: u64,
    need_track: bool,
) -> Option<Vec<u8>> {
    let fields = children(d, moov(d)?)?;
    if find(&fields, b"mvex").is_some() {
        return None;
    }
    let need_id = identifier(d).is_none();
    let mut out = Vec::new();
    let header = find(&fields, b"mvhd")?;
    let mut mvhd = header.bytes(d).to_vec();
    let mut added = Vec::new();
    if need_track {
        if mvhd.len() < if mvhd.first() == Some(&1) { 112 } else { 100 } {
            return None;
        }
        added = new_track(d, &fields, &mut mvhd, prefix.checked_add(8)?, time)?;
        out.extend(atom(b"mdat", &atom(&1u32.to_be_bytes(), &[0xff])?)?);
    }
    let mut contents = atom(b"mvhd", &mvhd)?;
    for f in &fields {
        if f.kind == *b"mvhd" || (need_id && f.kind == *b"meta") {
            continue;
        }
        contents.extend_from_slice(&d[f.start..f.end]);
    }
    contents.extend(added);
    if need_id {
        contents.extend(insert_id(d, find(&fields, b"meta"), id)?);
    }
    out.extend(atom(b"moov", &contents)?);
    Some(out)
}
