// SPDX-License-Identifier: Apache-2.0
//! JPEG image boundaries, XMP storage and CIPA MPF offsets.
use memchr::{memchr, memmem};
use std::ops::Range;

pub(crate) const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
pub(crate) const EXIF: &[u8] = b"Exif\0\0";
pub(crate) const MPF: &[u8] = b"MPF\0";

/// Read a complete JPEG, skipping marker payloads (which can themselves
/// contain thumbnails), restart markers, and 0xff00 entropy escapes.
fn scan(d: &[u8], mut visit: impl FnMut(u8, Range<usize>)) -> Option<usize> {
    if !d.starts_with(b"\xff\xd8") {
        return None;
    }
    let mut pos = 2;
    let mut entropy = false;
    let mut saw_scan = false;
    loop {
        if entropy {
            pos += memchr(0xff, d.get(pos..)?)?;
        }
        if *d.get(pos)? != 0xff {
            return None;
        }
        while *d.get(pos)? == 0xff {
            pos += 1;
        }
        let start = pos - 1;
        let marker = d[pos];
        pos += 1;
        match marker {
            0xd9 => return saw_scan.then_some(pos),
            0 | 0xd0..=0xd7 if entropy => continue,
            0 | 0xd0..=0xd8 => return None,
            0x01 => continue,
            _ => {}
        }
        entropy = marker == 0xda;
        saw_scan |= entropy;
        let len = u16::from_be_bytes(d.get(pos..pos + 2)?.try_into().ok()?) as usize;
        if len < 2 || len > d.len() - pos {
            return None;
        }
        pos += len;
        visit(marker, start..pos);
    }
}

pub(crate) fn segment(d: &[u8], marker: u8, prefix: &[u8]) -> Option<Range<usize>> {
    let mut found = None;
    scan(d, |tag, r| {
        if tag == marker && found.is_none() && d[r.start + 4..r.end].starts_with(prefix) {
            found = Some(r);
        }
    })?;
    found
}

#[derive(Clone)]
pub(crate) struct Layout {
    pub primary: usize,
    pub end: usize,
    pub gain: Option<usize>,
    packet: Option<Range<usize>>,
    exif: Option<Range<usize>>,
    insert: usize,
}

impl Layout {
    pub fn parse(d: &[u8]) -> Option<Self> {
        let mut packet = None;
        let mut exif = None;
        let mut insert = 2;
        let mut duplicate = false;
        let primary = scan(d, |marker, r| {
            let body = &d[r.start + 4..r.end];
            if marker == 0xe1 && body.starts_with(XMP) {
                duplicate |= packet.replace(r).is_some();
            } else if marker == 0xe1 && body.starts_with(EXIF) {
                insert = r.end;
                if exif.is_none() {
                    exif = Some(r.start + 4 + EXIF.len()..r.end);
                }
            } else if marker == 0xe0 && insert == 2 {
                insert = r.end;
            }
        })?;
        if duplicate {
            return None;
        }
        let mut end = primary;
        let mut gain = None;
        // JPEG gain maps are independent images following the primary EOI.
        // Keep other contiguous Multi-Picture images byte for byte as well.
        while d[end..].starts_with(b"\xff\xd8") {
            let n = scan(&d[end..], |_, _| {})?;
            let image = &d[end..end + n];
            if end == primary
                && [
                    b"http://ns.adobe.com/hdr-gain-map/1.0/".as_slice(),
                    b"urn:iso:std:iso:ts:21496:",
                    b"http://ns.apple.com/HDRGainMap/",
                ]
                .iter()
                .any(|m| memmem::find(image, m).is_some())
            {
                gain = Some(n);
            }
            end += n;
        }
        Some(Self {
            primary,
            end,
            gain,
            packet,
            exif,
            insert,
        })
    }

    fn tiff_xmp(&self, d: &[u8]) -> Option<(IfdEntry, Range<usize>)> {
        let tiff = self.exif.clone()?;
        let entry = IfdEntry::read(&d[tiff.clone()], 700)?;
        let field = entry.bytes(&d[tiff.clone()])?;
        Some((entry, field.start + tiff.start..field.end + tiff.start))
    }

    pub fn xmp<'a>(&self, d: &'a [u8]) -> Option<&'a [u8]> {
        if let Some(r) = self.packet.as_ref() {
            return d.get(r.start + 4 + XMP.len()..r.end);
        }
        let (_, xmp) = self.tiff_xmp(d)?;
        d.get(xmp)
    }

    pub fn write(&self, d: &[u8], xml: &str) -> Result<Vec<u8>, String> {
        let len = u16::try_from(2 + XMP.len() + xml.len())
            .map_err(|_| "XMP does not fit in a JPEG APP1 segment")?;
        let mut clean = d[..self.end].to_vec();
        if let Some(r) = &self.exif {
            repair_thumbnail(&mut clean[r.clone()]);
        }
        // Some cameras duplicate the motion packet in TIFF tag 700. Retire
        // that IFD entry without shifting any pointed-to Exif data.
        if let (Some(tiff), Some((entry, field))) = (&self.exif, self.tiff_xmp(d)) {
            let data = &d[field.clone()];
            if memmem::find(data, b"MotionPhoto").is_some()
                || memmem::find(data, b"MicroVideo").is_some()
            {
                if !data.starts_with(b"<") || field.start < tiff.start + entry.end {
                    return Err("Unsafe Exif XMP layout".into());
                }
                clean[field].fill(b' ');
                entry.remove(&mut clean[tiff.clone()]);
            }
        }
        let r = self.packet.clone().unwrap_or(self.insert..self.insert);
        let mut out = Vec::with_capacity(self.end - r.len() + len as usize + 2);
        out.extend_from_slice(&clean[..r.start]);
        out.extend_from_slice(b"\xff\xe1");
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(XMP);
        out.extend_from_slice(xml.as_bytes());
        out.extend_from_slice(&clean[r.end..]);
        repair_mpf(&clean, &mut out)?;
        Ok(out)
    }
}

struct IfdEntry {
    little: bool,
    start: usize,
    end: usize,
    tag: usize,
    count: u16,
}

fn short(d: &[u8], pos: usize, little: bool) -> Option<u16> {
    let b = d.get(pos..pos.checked_add(2)?)?.try_into().ok()?;
    Some(if little {
        u16::from_le_bytes(b)
    } else {
        u16::from_be_bytes(b)
    })
}

fn long(d: &[u8], pos: usize, little: bool) -> Option<usize> {
    let b = d.get(pos..pos.checked_add(4)?)?.try_into().ok()?;
    Some(if little {
        u32::from_le_bytes(b)
    } else {
        u32::from_be_bytes(b)
    } as usize)
}

impl IfdEntry {
    fn read(d: &[u8], key: u16) -> Option<Self> {
        let little = match d.get(..4)? {
            b"II*\0" => true,
            b"MM\0*" => false,
            _ => return None,
        };
        let start = long(d, 4, little)?;
        let count = short(d, start, little)?;
        let end = start.checked_add(6 + 12 * usize::from(count))?;
        if end > d.len() {
            return None;
        }
        let tag = (start + 2..end - 4)
            .step_by(12)
            .find(|&p| short(d, p, little) == Some(key))?;
        Some(Self {
            little,
            start,
            end,
            tag,
            count,
        })
    }

    fn bytes(&self, d: &[u8]) -> Option<Range<usize>> {
        let n = long(d, self.tag + 4, self.little)?;
        let value = long(d, self.tag + 8, self.little)?;
        let end = value.checked_add(n)?;
        (n > 4 && end <= d.len()).then_some(value..end)
    }

    fn remove(&self, d: &mut [u8]) {
        let n = self.count - 1;
        let b = if self.little {
            n.to_le_bytes()
        } else {
            n.to_be_bytes()
        };
        d[self.start..self.start + 2].copy_from_slice(&b);
        d.copy_within(self.tag + 12..self.end, self.tag);
        d[self.end - 12..self.end].fill(0);
    }
}

/// Update MPEntry size and image offsets after an Exif/XMP edit in the
/// primary JPEG. MPF uses offsets relative to its own TIFF byte-order marker.
pub(crate) fn repair_mpf(original: &[u8], edited: &mut [u8]) -> Result<(), String> {
    let Some(old) = segment(original, 0xe2, MPF) else {
        return Ok(());
    };
    let error = "Invalid MPF index in multi-picture JPEG";
    let new = segment(edited, 0xe2, MPF).ok_or(error)?;
    let base = new.start + 4 + MPF.len();
    let eoi = scan(edited, |_, _| {}).ok_or(error)?;
    let original_eoi = scan(original, |_, _| {}).ok_or(error)?;
    let tiff = &mut edited[base..new.end];
    relocate_mpf(
        tiff,
        (old.start + 4 + MPF.len()) as u64,
        original_eoi as u64,
        base as u64,
        eoi as u64,
    )
}

pub(crate) fn relocate_mpf(
    tiff: &mut [u8],
    old_base: u64,
    original_eoi: u64,
    base: u64,
    eoi: u64,
) -> Result<(), String> {
    let error = "Invalid MPF index in multi-picture JPEG";
    let field = IfdEntry::read(tiff, 0xb002).ok_or(error)?;
    let table = field.bytes(tiff).ok_or(error)?;
    if table.start < field.end || table.len() % 16 != 0 {
        return Err(error.into());
    }
    let write = |data: &mut [u8], n: u64| -> Result<(), String> {
        let n = u32::try_from(n).map_err(|_| error)?;
        data.copy_from_slice(&if field.little {
            n.to_le_bytes()
        } else {
            n.to_be_bytes()
        });
        Ok(())
    };
    for (i, item) in tiff[table].as_chunks_mut::<16>().0.iter_mut().enumerate() {
        if i == 0 {
            write(&mut item[4..8], eoi)?;
            continue;
        }
        let offset = long(item, 8, field.little).ok_or(error)?;
        let target = (offset as u64).checked_add(old_base).ok_or(error)?;
        let after_primary = target.checked_sub(original_eoi).ok_or(error)?;
        let new_target = eoi
            .checked_sub(base)
            .ok_or(error)?
            .checked_add(after_primary)
            .ok_or(error)?;
        write(&mut item[8..12], new_target)?;
    }
    Ok(())
}

pub(crate) fn embedded_xmp(tiff: &[u8]) -> Option<&[u8]> {
    tiff.get(IfdEntry::read(tiff, 700)?.bytes(tiff)?)
}
pub(crate) fn retire_xmp(tiff: &mut [u8]) -> Result<bool, String> {
    let Some(entry) = IfdEntry::read(tiff, 700) else {
        return Ok(false);
    };
    let Some(field) = entry.bytes(tiff) else {
        return Ok(false);
    };
    let data = &tiff[field.clone()];
    if memmem::find(data, b"MotionPhoto").is_none() && memmem::find(data, b"MicroVideo").is_none() {
        return Ok(false);
    }
    if !data.starts_with(b"<") || field.start < entry.end {
        return Err("Unsafe Exif XMP layout".into());
    }
    tiff[field].fill(b' ');
    entry.remove(tiff);
    Ok(true)
}

// A shared JPEG may have lost part of its thumbnail. Disconnect invalid
// JPEG IFD1 only. Never relocate the main IFD, MakerNote or image bytes.
pub(crate) fn repair_thumbnail(d: &mut [u8]) -> bool {
    let le = match d.get(..4) {
        Some(b"II*\0") => true,
        Some(b"MM\0*") => false,
        _ => return false,
    };
    let Some(root) = long(d, 4, le).filter(|&v| v >= 8 && v < d.len()) else {
        return false;
    };
    let Some(n) = short(d, root, le) else {
        return false;
    };
    let link = root + 2 + 12 * usize::from(n);
    let Some(next) = long(d, link, le).filter(|&v| v >= link + 4 && v < d.len()) else {
        return false;
    };
    let Some(count) = short(d, next, le) else {
        return false;
    };
    let end = next + 2 + 12 * usize::from(count);
    if long(d, end, le) != Some(0) {
        return false;
    }
    let mut offset = None;
    let mut size = None;
    let mut bad = false;
    for i in (next + 2..end).step_by(12) {
        if long(d, i + 4, le) != Some(1) {
            continue;
        }
        let value = long(d, i + 8, le);
        match (short(d, i, le), short(d, i + 2, le)) {
            (Some(513), Some(4)) => offset = value,
            (Some(514), Some(4)) => size = value,
            (Some(282 | 283), Some(5)) => bad |= value.is_some_and(|v| v > d.len() - 8),
            _ => {}
        }
    }
    let (Some(start), Some(len)) = (offset, size) else {
        return false;
    };
    if bad || start > d.len() || len > d.len() - start {
        d[link..link + 4].fill(0);
        return true;
    }
    false
}

#[test]
fn only_disconnect_broken_thumbnail() {
    let mut d = b"MM\0*\0\0\0\x08\0\0\0\0\0\x0e\0\x03".to_vec();
    for (tag, kind, value) in [(513u16, 4u16, 64u32), (514, 4, 4), (282, 5, 56)] {
        d.extend(tag.to_be_bytes());
        d.extend(kind.to_be_bytes());
        d.extend(1u32.to_be_bytes());
        d.extend(value.to_be_bytes());
    }
    d.resize(68, 0);
    assert!(!repair_thumbnail(&mut d));
    d[51] = 69;
    assert!(repair_thumbnail(&mut d));
    assert_eq!(&d[10..14], &[0; 4]);
}
