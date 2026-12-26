// SPDX-License-Identifier: Apache-2.0
//! Read namespace-qualified XMP and edit only motion-related ranges.
use crate::Profile;
use roxmltree::{Document, Node};
use std::ops::Range;

const CAMERA: &str = "http://ns.google.com/photos/1.0/camera/";
const EASYLINK: &str = "urn:easylink:motionphoto:1";
const OPLUS: &str = "http://ns.oplus.com/photos/1.0/camera/";
const VIVO: &str = "http://ns.vivo.com/photos/1.0/camera/";
const CONTAINER: &str = "http://ns.google.com/photos/1.0/container/";
const ITEM: &str = "http://ns.google.com/photos/1.0/container/item/";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const EMPTY: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"></rdf:RDF></x:xmpmeta>"#;

#[derive(Default)]
pub(crate) struct Hints {
    pub disabled: bool,
    pub standard: bool,
    pub descriptions: usize,
    pub legacy_declared: bool,
    pub legacy_offset: Option<u64>,
    pub oplus_length: Option<u64>,
    pub primary_padding: Option<u64>,
    pub directory_length: Option<u64>,
    pub declared: bool,
    pub length: Option<u64>,
    pub time: Option<u64>,
    pub gain: Option<u64>,
    pub profile: Option<Profile>,
    pub added_uuid: bool,
}

fn property<'a>(n: Node<'a, '_>, ns: &str, key: &str) -> Option<&'a str> {
    n.attribute((ns, key))
        .or_else(|| n.children().find(|c| c.has_tag_name((ns, key)))?.text())
        .map(str::trim)
}

fn read_packet(data: &[u8]) -> Option<&str> {
    // A single standard APP1 cannot exceed 64 KiB. Keep HEIF metadata
    // bounded too, independently of the outer resource size.
    if data.len() > 4 * 1024 * 1024 {
        return None;
    }
    std::str::from_utf8(data)
        .ok()
        .map(|s| s.trim_matches(|c: char| c.is_whitespace() || c == '\0' || c == '\u{feff}'))
}

pub(crate) fn hints(data: Option<&[u8]>) -> Hints {
    let mut result = Hints::default();
    let Some(doc) = data
        .and_then(read_packet)
        .and_then(|p| Document::parse(p).ok())
    else {
        return result;
    };
    // RDF properties can be distributed over multiple descriptions. Keep
    // the OPlus hints independent of the order of properties and prefixes.
    let mut oplus_time = None;
    let mut oplus_length = None;
    let mut legacy = false;
    let mut legacy_time = None;
    let mut legacy_offset = None;
    for n in doc.descendants().filter(Node::is_element) {
        if n.has_tag_name((RDF, "Description")) {
            result.descriptions += 1;
            let camera = |key| property(n, CAMERA, key);
            result.standard |=
                camera("MotionPhoto") == Some("1") && camera("MotionPhotoVersion") == Some("1");
            result.added_uuid |= property(n, EASYLINK, "AddedSharingUUID") == Some("1");
            if let Some(v) = camera("MotionPhoto") {
                result.disabled |= v != "1";
                result.declared |= v == "1";
            }
            if let Some(t) = camera("MotionPhotoPresentationTimestampUs") {
                result.time = t.parse().ok();
            }
            legacy |= camera("MicroVideo") == Some("1");
            if let Some(s) = camera("MicroVideoPresentationTimestampUs") {
                legacy_time = s.parse().ok();
            }
            if let Some(s) = camera("MicroVideoOffset") {
                legacy_offset = s.parse().ok();
            }
            let primary = property(n, OPLUS, "MotionPhotoPrimaryPresentationTimestampUs");
            let length = property(n, OPLUS, "VideoLength");
            if property(n, OPLUS, "OLivePhotoVersion").is_some()
                || property(n, OPLUS, "MotionPhotoOwner").is_some()
                || primary.is_some()
                || length.is_some()
            {
                result.profile = Some(Profile::Oplus);
                oplus_time = oplus_time.or_else(|| primary?.parse().ok());
                oplus_length = oplus_length.or_else(|| length?.parse().ok());
            }
            if property(n, VIVO, "VMotionPhotoVersion").is_some() {
                result.profile = Some(Profile::Vivo);
            }
        }
        if let Some(semantic) = property(n, ITEM, "Semantic") {
            let len = property(n, ITEM, "Length").and_then(|s| s.parse().ok());
            match semantic {
                "MotionPhoto" => result.length = len,
                "Primary" => {
                    result.primary_padding =
                        property(n, ITEM, "Padding").unwrap_or("0").parse().ok()
                }
                "GainMap" => result.gain = len,
                _ => {}
            }
        }
    }
    result.directory_length = result.length;
    result.legacy_declared = legacy;
    result.legacy_offset = legacy_offset.filter(|_| legacy);
    result.oplus_length = oplus_length;
    if result.profile == Some(Profile::Oplus) {
        result.time = result.time.or(oplus_time);
        result.length = result.length.filter(|&len| len > 0).or(oplus_length);
        result.declared = true;
    }
    if legacy {
        if result.profile.is_none() {
            result.profile = Some(Profile::Legacy);
        }
        if !result.declared {
            result.declared = true;
            result.length = legacy_offset;
            result.time = legacy_time;
        }
    }
    result
}

pub(crate) struct Metadata {
    pub profile: Profile,
    pub video_len: u64,
    pub video_mime: &'static str,
    pub padding: usize,
    pub timestamp: Option<u64>,
    pub added_uuid: bool,
}

fn motion(ns: Option<&str>, key: &str) -> bool {
    matches!(
        (ns, key),
        (
            Some(CAMERA),
            "MotionPhoto"
                | "MotionPhotoVersion"
                | "MotionPhotoPresentationTimestampUs"
                | "MicroVideo"
                | "MicroVideoVersion"
                | "MicroVideoOffset"
                | "MicroVideoPresentationTimestampUs"
        ) | (
            Some(OPLUS),
            "OLivePhotoVersion"
                | "MotionPhotoOwner"
                | "VideoLength"
                | "MotionPhotoPrimaryPresentationTimestampUs"
        ) | (Some(VIVO), "VMotionPhotoVersion" | "VMediaKitVersion")
            | (Some(EASYLINK), "AddedSharingUUID")
    )
}

fn describe(mime: &str, gain: Option<u64>, meta: Option<&Metadata>) -> String {
    if meta.is_none() && gain.is_none() {
        return String::new();
    }
    let mut s = format!(
        r#"<rdf:Description xmlns:rdf="{RDF}" rdf:about="" xmlns:Container="{CONTAINER}" xmlns:Item="{ITEM}""#
    );
    let mut padding = 0;
    if let Some(m) = meta {
        padding = m.padding;
        let len = m.video_len;
        let time = m
            .timestamp
            .map_or_else(|| "-1".to_owned(), |n| n.to_string());
        s.push_str(&format!(r#" xmlns:GCamera="{CAMERA}" GCamera:MotionPhoto="1" GCamera:MotionPhotoVersion="1" GCamera:MotionPhotoPresentationTimestampUs="{time}""#));
        if m.added_uuid {
            // A native UUID is part of the supplied MP4. Only the UUID we
            // add during this specific operation is a removable envelope.
            s.push_str(&format!(
                r#" xmlns:elmp="{EASYLINK}" elmp:AddedSharingUUID="1""#
            ));
        }
        match m.profile {
            Profile::Oplus => s.push_str(&format!(r#" xmlns:OpCamera="{OPLUS}" OpCamera:MotionPhotoOwner="oplus" OpCamera:OLivePhotoVersion="2" OpCamera:VideoLength="{len}" OpCamera:MotionPhotoPrimaryPresentationTimestampUs="{time}""#)),
            Profile::Vivo => s.push_str(&format!(r#" xmlns:VCamera="{VIVO}" VCamera:VMotionPhotoVersion="1""#)),
            _ => {}
        }
        // vivo Gallery needs the EOF-relative offset including the sharing UUID.
        if matches!(m.profile, Profile::Legacy | Profile::Vivo) {
            s.push_str(&format!(r#" GCamera:MicroVideo="1" GCamera:MicroVideoVersion="1" GCamera:MicroVideoOffset="{len}" GCamera:MicroVideoPresentationTimestampUs="{time}""#));
        }
    }
    s.push_str("><Container:Directory><rdf:Seq>");
    let mut item = |semantic: &str, mime: &str, size: u64, pad: usize| {
        s.push_str(&format!(
            r#"<rdf:li rdf:parseType="Resource"><Container:Item Item:Semantic="{semantic}" Item:Mime="{mime}" Item:Length="{size}""#
        ));
        if pad > 0 {
            s.push_str(&format!(r#" Item:Padding="{pad}""#));
        }
        s.push_str("/></rdf:li>");
    };
    // Padding is legal only immediately after the primary. On a Samsung
    // HDR JPEG the SEF header follows the gain JPEG, so list its own bytes
    // there instead. Both the gain map and movie remain independently
    // addressable from the start of the image or from EOF.
    item("Primary", mime, 0, if gain.is_some() { 0 } else { padding });
    if let Some(size) = gain {
        item("GainMap", "image/jpeg", size, 0);
        if padding > 0 {
            item("SamsungSEF", "application/octet-stream", padding as u64, 0);
        }
    }
    if let Some(m) = meta {
        item("MotionPhoto", m.video_mime, m.video_len, 0);
    }
    s.push_str("</rdf:Seq></Container:Directory></rdf:Description>");
    s
}

/// Media3 checks each rdf:Description for the motion flag and can reject
/// an otherwise valid packet with HDR or ExtendedXMP in a separate one.
/// Coalesce properties of the primary subject, never other RDF resources.
/// If the scopes or values conflict, retain the separate descriptions
/// rather than silently rebinding private properties.
fn coalesce(doc: &Document<'_>) -> Option<String> {
    use std::collections::BTreeMap;
    let xml = doc.input_text();
    let root = doc.descendants().find(|n| n.has_tag_name((RDF, "RDF")))?;
    let nodes = root.children().filter(|n| {
        n.has_tag_name((RDF, "Description"))
            && n.attribute((RDF, "about")).unwrap_or("").is_empty()
            && !n.has_attribute((RDF, "ID"))
            && !n.has_attribute((RDF, "nodeID"))
    });
    nodes.clone().nth(1)?;
    let mut namespaces = BTreeMap::new();
    let mut attributes = BTreeMap::new();
    let mut merged = String::with_capacity(xml.len());
    let mut body = String::new();
    let mut prev = 0;
    for n in nodes {
        merged.push_str(&xml[prev..n.range().start]);
        prev = n.range().end;
        for ns in n.namespaces() {
            if let Some(old) = namespaces.insert(ns.name(), ns.uri()) {
                if old != ns.uri() {
                    return None;
                }
            }
        }
        for a in n.attributes() {
            let key = (a.namespace(), a.name());
            if let Some((old, _)) = attributes.insert(key, (a.value(), &xml[a.range()])) {
                if old != a.value() {
                    return None;
                }
            }
        }
        // Preserve raw XML, including nested elements and escape sequences.
        if let Some(child) = n.first_child() {
            let end = n.range().start + xml[n.range()].rfind("</")?;
            body.push_str(xml[child.range().start..end].trim());
        }
    }
    merged.push_str("<rdf:Description");
    for (prefix, uri) in namespaces {
        if root.lookup_namespace_uri(prefix) == Some(uri) {
            continue;
        }
        merged.push_str(" xmlns");
        if let Some(p) = prefix {
            merged.push(':');
            merged.push_str(p);
        }
        let escaped = uri
            .replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;");
        merged.push_str(&format!(r#"="{escaped}""#));
    }
    for (_, raw) in attributes.values() {
        merged.push(' ');
        merged.push_str(raw);
    }
    merged.push('>');
    merged.push_str(&body);
    merged.push_str("</rdf:Description>");
    merged.push_str(&xml[prev..]);
    Some(merged)
}

/// Operate on XML token ranges so unrecognized fields, prefixes, private
/// data and references to Adobe Extended XMP survive a conversion.
pub(crate) fn rewrite(
    old: Option<&[u8]>,
    mime: &str,
    gain: Option<u64>,
    meta: Option<&Metadata>,
) -> Result<String, String> {
    let original = match old {
        Some(bytes) => read_packet(bytes).ok_or("Invalid or oversized XMP")?,
        None => EMPTY,
    };
    let doc = Document::parse(original).map_err(|_| "Malformed XMP packet")?;
    let root = doc
        .descendants()
        .find(|n| n.has_tag_name((RDF, "RDF")))
        .ok_or("Missing XMP RDF element")?;
    let mut edits: Vec<Range<usize>> = Vec::new();
    for n in root.descendants().filter(Node::is_element) {
        let tag = n.tag_name();
        // A directory emitted in its own description must be replaced as
        // a unit. Leaving its empty wrapper would grow XMP on every repack.
        if n.has_tag_name((RDF, "Description"))
            && n.children()
                .any(|c| c.has_tag_name((CONTAINER, "Directory")))
            && n.children().all(|c| {
                c.has_tag_name((CONTAINER, "Directory"))
                    || (c.is_text() && c.text().is_some_and(|v| v.trim().is_empty()))
            })
            && n.attributes().all(|a| {
                motion(a.namespace(), a.name())
                    || (a.namespace() == Some(RDF) && a.name() == "about" && a.value().is_empty())
            })
        {
            edits.push(n.range());
        }
        if n.has_tag_name((CONTAINER, "Directory")) {
            for child in n.descendants().filter(Node::is_element) {
                if let Some(key) = property(child, ITEM, "Semantic") {
                    match key {
                        "Primary" | "MotionPhoto" => {}
                        "SamsungSEF"
                            if property(child, ITEM, "Mime")
                                == Some("application/octet-stream")
                                && property(child, ITEM, "Length").and_then(|s| s.parse().ok())
                                    == Some(crate::vendors::SEF_PREFIX.len()) => {}
                        "GainMap" if gain.is_some() => {}
                        "GainMap" => {
                            return Err("XMP declares a gain map with no verified image".into())
                        }
                        _ => return Err(format!("Cannot safely relocate container item {key}")),
                    }
                }
            }
            edits.push(n.range());
        } else if motion(tag.namespace(), tag.name()) {
            edits.push(n.range());
        }
        for a in n.attributes() {
            if motion(a.namespace(), a.name()) {
                edits.push(a.range());
            }
        }
    }
    let mut xml = String::with_capacity(original.len() + 1500);
    let mut prev = 0;
    let range = root.range();
    let short = original[range.clone()].ends_with("/>");
    let boundary = if short {
        range.end - 2
    } else {
        range.start
            + original[range.clone()]
                .rfind("</")
                .ok_or("Invalid RDF closing tag")?
    };
    for r in edits {
        if r.start < prev {
            continue;
        }
        xml.push_str(&original[prev..r.start]);
        prev = r.end;
    }
    xml.push_str(&original[prev..boundary]);
    if short {
        xml.push('>');
    }
    xml.push_str(&describe(mime, gain, meta));
    if short {
        let prefix = original[range.start + 1..boundary]
            .split_whitespace()
            .next()
            .ok_or("Empty RDF tag")?;
        xml.push_str(&format!("</{prefix}>"));
        xml.push_str(&original[range.end..]);
    } else {
        xml.push_str(&original[boundary..]);
    }
    let doc = Document::parse(&xml).map_err(|_| "Failed to serialize XMP")?;
    if meta.is_some() || gain.is_some() {
        if let Some(merged) = coalesce(&doc) {
            Document::parse(&merged).map_err(|_| "Failed to merge XMP")?;
            return Ok(merged);
        }
    }
    Ok(xml)
}
