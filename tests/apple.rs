// SPDX-License-Identifier: Apache-2.0
//! Build metadata and deliberately opaque sample bytes in memory.
//! No camera footage or camera-specific identifiers are test dependencies.
use easylink_motionphoto::apple::{identifier, pair, timestamp_us};

const JPEG: &[u8] = b"\xff\xd8\xff\xda\0\x02still sample\xff\xd9";
const SAMPLE: &[u8] = b"opaque video sample";

fn atom(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
    [&((data.len() + 8) as u32).to_be_bytes()[..], name, data].concat()
}

fn mp4(fast: bool, version: u8) -> Vec<u8> {
    let ftyp = atom(b"ftyp", b"isom\0\0\0\0isom");
    let mdat = atom(b"mdat", SAMPLE);
    let mut mvhd = vec![0; if version == 1 { 112 } else { 100 }];
    mvhd[0] = version;
    let scale = if version == 1 { 20 } else { 12 };
    mvhd[scale..scale + 4].copy_from_slice(&1000u32.to_be_bytes());
    mvhd[scale + 4 + 4 * version as usize..scale + 8 + 4 * version as usize]
        .copy_from_slice(&3000u32.to_be_bytes());
    *mvhd.last_mut().unwrap() = 1; // stale next ID, track 1 is taken
    let mut tkhd = [0; 84];
    tkhd[15] = 1;
    let hdlr = atom(b"hdlr", b"\0\0\0\0\0\0\0\0vide");
    let trak = atom(
        b"trak",
        &[atom(b"tkhd", &tkhd), atom(b"mdia", &hdlr)].concat(),
    );
    let moov = atom(b"moov", &[atom(b"mvhd", &mvhd), trak].concat());
    if fast {
        [ftyp, moov, mdat].concat()
    } else {
        [ftyp, mdat, moov].concat()
    }
}

fn position(data: &[u8], what: &[u8]) -> usize {
    data.windows(what.len()).position(|b| b == what).unwrap()
}

#[test]
fn preserves_old_offsets_and_allocates_noncolliding_track() {
    for fast in [true, false] {
        for version in [0, 1] {
            let source = mp4(fast, version);
            let (image, movie) = pair(JPEG, &source, Some(1_123_400)).unwrap();
            let id = identifier(&image).unwrap();
            assert_eq!(id.len(), 36);
            assert_eq!(identifier(&movie), Some(id));
            assert_eq!(timestamp_us(&movie), Some(1_123_000));
            assert_eq!(position(&movie, SAMPLE), position(&source, SAMPLE));
            assert!(image.ends_with(&JPEG[2..]));
            let tkhd = movie.windows(4).rposition(|b| b == b"tkhd").unwrap();
            assert_eq!(&movie[tkhd + 16..tkhd + 20], &2u32.to_be_bytes());
            assert_eq!(pair(&image, &movie, None).unwrap(), (image, movie));
        }
    }
}

#[test]
fn one_sided_id_is_preserved_but_mismatches_are_rejected() {
    let source = mp4(true, 0);
    let (first, video) = pair(JPEG, &source, None).unwrap();
    assert_eq!(timestamp_us(&video), Some(1_500_000));
    let (again, unchanged) = pair(JPEG, &video, Some(1)).unwrap();
    assert_eq!(first, again);
    assert_eq!(video, unchanged);
    let (second, movie) = pair(&first, &source, Some(0)).unwrap();
    assert_eq!(first, second);
    assert_eq!(timestamp_us(&movie), Some(0));
    let (_, other) = pair(JPEG, &source, Some(u64::MAX)).unwrap();
    assert_eq!(timestamp_us(&other), Some(2_999_000));
    assert!(pair(&first, &other, None).is_err());
}

#[test]
fn checks_mdat_sample_and_ignores_orphan_metadata() {
    let (_, mut movie) = pair(JPEG, &mp4(true, 0), Some(800_000)).unwrap();
    let offset = position(&movie, b"stco") + 12;
    movie[offset..offset + 4].fill(0);
    assert_eq!(timestamp_us(&movie), None);
    assert!(pair(JPEG, &movie, None).is_err());
    let ty = position(&movie, b"moov");
    movie[ty..ty + 4].copy_from_slice(b"free");
    assert_eq!(identifier(&movie), None);
}

#[test]
fn rejects_truncation_and_malformed_exif() {
    let source = mp4(false, 0);
    for end in 0..source.len() {
        assert!(pair(JPEG, &source[..end], None).is_err());
    }
    let truncated = b"\xff\xd8\xff\xe1\0\x0aExif\0\0II\xff\xda\0\x02x\xff\xd9";
    assert!(pair(truncated, &source, None).is_err());
    assert!(pair(&JPEG[..JPEG.len() - 1], &source, None).is_err());
}
