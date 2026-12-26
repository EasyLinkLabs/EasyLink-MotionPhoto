// SPDX-License-Identifier: Apache-2.0
//! Independent checks of the written XMP directory, not just decoder round trips.
use easylink_motionphoto::{extract_still, inspect, pack};
use roxmltree::Document;

mod common;
use common::{atom, heif};

const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const ITEM: &str = "http://ns.google.com/photos/1.0/container/item/";
const CAMERA: &str = "http://ns.google.com/photos/1.0/camera/";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

fn movie() -> Vec<u8> {
    let handler = atom(b"hdlr", b"\0\0\0\0\0\0\0\0vide");
    [
        atom(b"ftyp", b"isom\0\0\0\0mp42"),
        atom(b"moov", &atom(b"trak", &atom(b"mdia", &handler))),
        atom(b"mdat", b"sample"),
    ]
    .concat()
}
fn jpeg(xmp: &str) -> Vec<u8> {
    let size = (XMP.len() + xmp.len() + 2) as u16;
    [
        b"\xff\xd8\xff\xe1".as_slice(),
        &size.to_be_bytes(),
        XMP,
        xmp.as_bytes(),
        b"\xff\xda\0\x02image\xff\xd9",
    ]
    .concat()
}

fn packet(image: &[u8]) -> Document<'_> {
    if image.get(4..8) == Some(b"ftyp") {
        let pos = memchr::memmem::find(image, b"<x:xmpmeta").unwrap();
        let close = b"</x:xmpmeta>";
        let end = memchr::memmem::find(image, close).unwrap() + close.len();
        return Document::parse(std::str::from_utf8(&image[pos..end]).unwrap()).unwrap();
    }
    let pos = memchr::memmem::find(image, XMP).unwrap();
    let len = u16::from_be_bytes([image[pos - 2], image[pos - 1]]) as usize;
    Document::parse(std::str::from_utf8(&image[pos + XMP.len()..pos + len - 2]).unwrap()).unwrap()
}

#[test]
fn one_primary_description_keeps_private_fields_and_nested_xml() {
    let original = jpeg(&format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><r:RDF xmlns:r="{RDF}">
        <r:Description r:about="" xmlns:old="{CAMERA}" old:MicroVideoOffset="123" xmlns:private="urn:phone?a&amp;b" private:Note="&lt;quoted&gt;">
          <private:Record><private:Key>á &amp; 文</private:Key></private:Record>
        </r:Description>
        <r:Description xmlns:note="http://ns.adobe.com/xmp/note/" note:HasExtendedXMP="A1"/>
        <r:Description xmlns:hdrgm="http://ns.adobe.com/hdr-gain-map/1.0/" hdrgm:Version="1.0"/>
    </r:RDF></x:xmpmeta>"#
    ));
    let video = movie();
    for target in [
        "google", "xiaomi", "samsung", "vivo", "huawei", "honor", "oppo", "oneplus",
    ] {
        let out = pack(&original, &video, Some(1122), target).unwrap();
        let doc = packet(&out);
        let mut descriptions = doc
            .descendants()
            .filter(|n| n.has_tag_name((RDF, "Description")));
        let n = descriptions.next().unwrap();
        assert!(descriptions.next().is_none());
        assert_eq!(n.attribute((CAMERA, "MotionPhoto")), Some("1"));
        assert_ne!(n.attribute((CAMERA, "MicroVideoOffset")), Some("123"));
        assert_eq!(n.attribute(("urn:phone?a&b", "Note")), Some("<quoted>"));
        assert_eq!(
            n.attribute(("http://ns.adobe.com/xmp/note/", "HasExtendedXMP")),
            Some("A1")
        );
        assert_eq!(
            n.attribute(("http://ns.adobe.com/hdr-gain-map/1.0/", "Version")),
            Some("1.0")
        );
        let key = n
            .descendants()
            .find(|c| c.has_tag_name(("urn:phone?a&b", "Key")))
            .unwrap();
        assert_eq!(key.text(), Some("á & 文"));
        // Repeated export should not grow the XML or lose opaque fields.
        assert_eq!(pack(&out, &video, Some(1122), target).unwrap(), out);
    }
}

#[test]
fn conflicting_namespaces_and_distinct_subjects_remain_intact() {
    let original = jpeg(&format!(
        r#"<rdf:RDF xmlns:rdf="{RDF}">
        <rdf:Description xmlns:p="urn:one" p:Note="left"/>
        <rdf:Description xmlns:p="urn:two" p:Note="right"/>
        <rdf:Description rdf:about="urn:other" xmlns:p="urn:two" p:Note="other"/>
    </rdf:RDF>"#
    ));
    let out = pack(&original, &movie(), None, "google").unwrap();
    let doc = packet(&out);
    for (ns, value) in [
        ("urn:one", "left"),
        ("urn:two", "right"),
        ("urn:two", "other"),
    ] {
        let n = doc
            .descendants()
            .find(|n| n.attribute((ns, "Note")) == Some(value))
            .unwrap();
        assert_eq!(
            n.attribute((RDF, "about")),
            (value == "other").then_some("urn:other")
        );
    }
}

#[test]
fn samsung_hdr_maps_the_gain_sef_and_movie_in_physical_order() {
    let gain = jpeg(r#"<g:GainMap xmlns:g="http://ns.adobe.com/hdr-gain-map/1.0/"/>"#);
    let primary = jpeg(&format!(r#"<rdf:RDF xmlns:rdf="{RDF}"/>"#));
    let original = [primary.clone(), gain.clone()].concat();
    let video = movie();
    let out = pack(&original, &video, Some(43), "samsung").unwrap();
    let doc = packet(&out);
    let mut position = memchr::memmem::find(&out, b"\xff\xd9").unwrap() + 2;
    let mut order = Vec::new();
    for n in doc
        .descendants()
        .filter(|n| n.has_attribute((ITEM, "Semantic")))
    {
        assert!(!n.has_attribute((ITEM, "Padding")));
        let size = n
            .attribute((ITEM, "Length"))
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let bytes = &out[position..position + size];
        let key = n.attribute((ITEM, "Semantic")).unwrap();
        match key {
            "Primary" => assert_eq!(size, 0),
            "GainMap" => assert_eq!(bytes, gain),
            "SamsungSEF" => assert_eq!(bytes, b"\0\x000\x0a\x10\0\0\0MotionPhoto_Data"),
            "MotionPhoto" => assert!(bytes.starts_with(&video) && bytes.ends_with(b"SEFT")),
            _ => panic!("Unexpected item: {key}"),
        }
        position += size;
        order.push(key);
    }
    assert_eq!(position, out.len());
    assert_eq!(order, ["Primary", "GainMap", "SamsungSEF", "MotionPhoto"]);
    let still = extract_still(&out, &inspect(&out).unwrap()).unwrap();
    assert!(still.ends_with(&gain));
    assert!(!packet(&still).input_text().contains("SamsungSEF"));
    // Non-HDR containers keep the padding immediately after the primary.
    for (image, size) in [(primary, "24"), (heif(b"heic"), "8")] {
        let out = pack(&image, &video, None, "samsung").unwrap();
        let doc = packet(&out);
        let nodes: Vec<_> = doc
            .descendants()
            .filter(|n| n.has_attribute((ITEM, "Padding")))
            .collect();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].attribute((ITEM, "Semantic")), Some("Primary"));
        assert_eq!(nodes[0].attribute((ITEM, "Padding")), Some(size));
    }
}
