// SPDX-License-Identifier: Apache-2.0
//! HEIF item storage. Keep all coded item locations stable. Metadata is
//! updated through its item identifier, never by searching image samples.
use crate::iso::{atom, atoms, Atom};
use std::ops::Range;

const XMP: &[u8; 4] = b"mime";
const EXIF: &[u8; 4] = b"Exif";
const RDF: &[u8] = b"application/rdf+xml\0";

fn get(d: &[u8], pos: &mut usize, width: usize) -> Option<usize> {
    let mut n = 0usize;
    for &byte in d.get(*pos..pos.checked_add(width)?)? {
        n = n.checked_mul(256)?.checked_add(byte as usize)?;
    }
    *pos += width;
    Some(n)
}

fn push_number(out: &mut Vec<u8>, n: usize, width: usize) -> Option<()> {
    if width > 8 || (width < 8 && (n as u64) >> (width * 8) != 0) {
        return None;
    }
    out.extend_from_slice(&(n as u64).to_be_bytes()[8 - width..]);
    Some(())
}

fn indexed(d: &[u8], kind: &[u8; 4]) -> Option<Atom> {
    atoms(d, 0, d.len())?.into_iter().find(|a| a.kind == *kind)
}

pub(crate) fn mime(d: &[u8]) -> Option<&'static str> {
    let a = Atom::read(d, 0)?;
    if a.kind != *b"ftyp" || a.bytes(d).len() < 8 {
        return None;
    }
    let mut result = None;
    for (i, b) in a.bytes(d).as_chunks::<4>().0.iter().enumerate() {
        if i == 1 {
            continue;
        }
        match b {
            b"avif" | b"avis" => return Some("image/avif"),
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" => result = Some("image/heic"),
            _ => {}
        }
    }
    result
}

struct Item {
    id: usize,
    entry: Range<usize>,
    extent: Option<Range<usize>>,
}

struct Table {
    meta: Atom,
    info: Atom,
    info_count: usize,
    info_width: usize,
    locations: Atom,
    sizes: [usize; 4],
    id_width: usize,
    refs: Option<Atom>,
    primary: usize,
    items: Vec<Item>,
    id: Option<usize>,
    max_id: usize,
}

impl Table {
    fn read(d: &[u8], kind: &[u8; 4]) -> Option<Self> {
        mime(d)?;
        let meta = indexed(d, b"meta")?;
        let children = atoms(d, meta.body + 4, meta.end)?;
        let find = |name: &[u8; 4]| children.iter().find(|a| a.kind == *name).copied();
        let info = find(b"iinf")?;
        let refs = find(b"iref");
        let pitm = find(b"pitm")?;
        let primary = get(
            pitm.bytes(d),
            &mut 4,
            if *pitm.bytes(d).first()? == 0 { 2 } else { 4 },
        )?;
        let locations = find(b"iloc")?;
        let info_width = if *info.bytes(d).first()? == 0 { 2 } else { 4 };
        let mut p = info.body + 4;
        let info_count = get(&d[..info.end], &mut p, info_width)?;
        let entries = atoms(d, p, info.end)?;
        if entries.len() != info_count {
            return None;
        }
        let mut id = None;
        let mut max_id = 0;
        for a in entries {
            if a.kind != *b"infe" {
                return None;
            }
            let entry = a.bytes(d);
            let width = match *entry.first()? {
                2 => 2,
                3 => 4,
                _ => return None,
            };
            let mut p = 4;
            let current = get(entry, &mut p, width)?;
            max_id = max_id.max(current);
            p += 2;
            if entry.get(p..p + 4)? == kind {
                let tail = entry.get(p + 4..)?;
                if kind == XMP && !tail.get(memchr::memchr(0, tail)? + 1..)?.starts_with(RDF) {
                    continue;
                }
                if id.replace(current).is_some() {
                    return None;
                }
            }
        }
        let b = locations.bytes(d);
        let v = *b.first()?;
        if v > 2 {
            return None;
        }
        let id_width = if v == 2 { 4 } else { 2 };
        let h = b.get(4..6)?;
        let sizes = [
            h[0] >> 4,
            h[0] & 15,
            h[1] >> 4,
            if v == 0 { 0 } else { h[1] & 15 },
        ]
        .map(usize::from);
        if sizes.iter().any(|s| *s > 8) {
            return None;
        }
        let [offset, length, base, index] = sizes;
        let mut pos = 6;
        let count = get(b, &mut pos, id_width)?;
        if count > 65536 {
            return None;
        }
        let mut items = Vec::new();
        for _ in 0..count {
            let start = pos;
            let item_id = get(b, &mut pos, id_width)?;
            max_id = max_id.max(item_id);
            let method = if v == 0 { 0 } else { get(b, &mut pos, 2)? & 15 };
            let reference = get(b, &mut pos, 2)?;
            let origin = get(b, &mut pos, base)?;
            let n = get(b, &mut pos, 2)?;
            let mut extent = None;
            if n == 1 && method <= 1 && reference == 0 {
                get(b, &mut pos, index)?;
                let offset = origin.checked_add(get(b, &mut pos, offset)?)?;
                let length = get(b, &mut pos, length)?;
                let (begin, limit) = if method == 0 {
                    (0, d.len())
                } else {
                    let idat = find(b"idat")?;
                    (idat.body, idat.end)
                };
                let first = offset.checked_add(begin)?;
                let end = first.checked_add(length)?;
                if end <= limit && length > 0 {
                    extent = Some(first..end);
                }
            } else {
                pos = pos.checked_add(n * (offset + length + index))?;
                if pos > b.len() {
                    return None;
                }
            }
            items.push(Item {
                id: item_id,
                entry: start..pos,
                extent,
            });
        }
        if pos != b.len() {
            return None;
        }
        Some(Self {
            meta,
            info,
            info_count,
            info_width,
            locations,
            sizes,
            id_width,
            refs,
            primary,
            items,
            id,
            max_id,
        })
    }

    fn range(&self) -> Option<Range<usize>> {
        self.items
            .iter()
            .find(|i| Some(i.id) == self.id)?
            .extent
            .clone()
    }

    fn add_item(&self, d: &[u8], id: usize, kind: &[u8; 4]) -> Option<(Vec<u8>, Vec<u8>)> {
        let mut info = self.info.bytes(d)[..4].to_vec();
        push_number(&mut info, self.info_count + 1, self.info_width)?;
        info.extend_from_slice(&self.info.bytes(d)[4 + self.info_width..]);
        let mut entry = vec![if self.id_width == 2 { 2 } else { 3 }, 0, 0, 1];
        push_number(&mut entry, id, self.id_width)?;
        entry.extend_from_slice(&[0, 0]);
        entry.extend_from_slice(kind);
        entry.push(0);
        if kind == XMP {
            entry.extend_from_slice(RDF);
        }
        info.extend(atom(b"infe", &entry)?);
        let mut refs = self
            .refs
            .map(|a| a.bytes(d).to_vec())
            .unwrap_or_else(|| vec![u8::from(self.id_width == 4), 0, 0, 0]);
        let width = match *refs.first()? {
            0 => 2,
            1 => 4,
            _ => return None,
        };
        let mut cdsc = vec![];
        push_number(&mut cdsc, id, width)?;
        cdsc.extend_from_slice(&[0, 1]);
        push_number(&mut cdsc, self.primary, width)?;
        refs.extend(atom(b"cdsc", &cdsc)?);
        Some((atom(b"iinf", &info)?, atom(b"iref", &refs)?))
    }

    fn write(&self, d: &[u8], kind: &[u8; 4], payload: &[u8]) -> Option<Vec<u8>> {
        let top = atoms(d, 0, d.len())?;
        if top
            .iter()
            .any(|a| a.kind == *b"mpvd" || d[a.start..a.start + 4] == [0; 4])
        {
            return None;
        }
        let mut out = d.to_vec();
        let id = self.id.unwrap_or(self.max_id.checked_add(1)?);
        // Blank obsolete XML only if it belongs exclusively to this item.
        // Never patch a foreign extent using an unchecked iloc pointer.
        if let Some(old) = self.range() {
            let in_mdat = top
                .iter()
                .any(|a| a.kind == *b"mdat" && a.body <= old.start && a.end >= old.end);
            let private = self.items.iter().filter(|i| i.id != id).all(|i| {
                i.extent
                    .as_ref()
                    .is_some_and(|r| r.end <= old.start || old.end <= r.start)
            });
            if kind == XMP && in_mdat && private {
                out[old.clone()].fill(b' ');
                if payload.len() <= old.len() {
                    out[old.start..old.start + payload.len()].copy_from_slice(payload);
                    return Some(out);
                }
            }
        }
        let [offset, length, base, index] = self.sizes;
        let old = self.locations.bytes(d);
        let mut iloc = old.get(..6)?.to_vec();
        push_number(
            &mut iloc,
            self.items.len() + usize::from(self.id.is_none()),
            self.id_width,
        )?;
        let mut entry = Vec::new();
        push_number(&mut entry, id, self.id_width)?;
        if old[0] != 0 {
            entry.extend_from_slice(&[0, 0]);
        }
        entry.extend_from_slice(&[0, 0]);
        let abs = out.len() + 8;
        push_number(&mut entry, if offset == 0 { abs } else { 0 }, base)?;
        entry.extend_from_slice(&[0, 1]);
        push_number(&mut entry, 0, index)?;
        push_number(&mut entry, if offset == 0 { 0 } else { abs }, offset)?;
        push_number(&mut entry, payload.len(), length)?;
        let mut found = false;
        for item in &self.items {
            if item.id == id {
                if found {
                    return None;
                }
                found = true;
                iloc.extend_from_slice(&entry);
            } else {
                iloc.extend_from_slice(&old[item.entry.clone()]);
            }
        }
        if found != self.id.is_some() {
            return None;
        }
        if !found {
            iloc.extend(entry);
        }
        let mut meta = self.meta.bytes(d).get(..4)?.to_vec();
        let new = if found {
            None
        } else {
            Some(self.add_item(d, id, kind)?)
        };
        for a in atoms(d, self.meta.body + 4, self.meta.end)? {
            match (&a.kind, &new) {
                (b"iloc", _) => meta.extend(atom(b"iloc", &iloc)?),
                (b"iinf", Some((info, _))) => meta.extend_from_slice(info),
                (b"iref", Some((_, refs))) => meta.extend_from_slice(refs),
                _ => meta.extend_from_slice(&d[a.start..a.end]),
            }
        }
        if let Some((_, refs)) = new {
            if self.refs.is_none() {
                meta.extend(refs);
            }
        }
        let meta = atom(b"meta", &meta)?;
        out.extend(atom(b"mdat", payload)?);
        if meta.len() == self.meta.end - self.meta.start {
            out[self.meta.start..self.meta.end].copy_from_slice(&meta);
        } else {
            // Growing a table must not shift absolute offsets into existing mdat boxes.
            out[self.meta.start + 4..self.meta.start + 8].copy_from_slice(b"free");
            out[self.meta.body..self.meta.end].fill(0);
            out.extend(meta);
        }
        Some(out)
    }
}

pub(crate) fn exif(still: &[u8]) -> Option<&[u8]> {
    still.get(Table::read(still, EXIF)?.range()?)
}

pub(crate) fn set_exif(still: &[u8], exif: &[u8]) -> Result<Vec<u8>, String> {
    Table::read(still, EXIF)
        .and_then(|t| t.write(still, EXIF, exif))
        .ok_or_else(|| "Unsupported HEIF Exif item layout".into())
}

pub(crate) fn xmp(still: &[u8]) -> Option<&[u8]> {
    still.get(Table::read(still, XMP)?.range()?)
}

pub(crate) fn set_xmp(still: &[u8], xmp: &[u8]) -> Result<Vec<u8>, String> {
    Table::read(still, XMP)
        .and_then(|t| t.write(still, XMP, xmp))
        .ok_or_else(|| "Unsupported HEIF XMP item layout".into())
}
