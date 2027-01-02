//! Strict, bounded container inspection for video artifacts (MP4, MOV, WebM).
//!
//! Never trusts a file's extension:
//! - MP4 / MOV: validates `ftyp` fits inside the buffer, checks the major brand,
//!   and walks bounded ISO BMFF boxes (`moov` -> `trak` -> `mdia` -> `hdlr`) to
//!   confirm a real `vide` video handler track exists.
//! - WebM: parses the bounded EBML header element and requires `DocType`
//!   (`0x4282`) to equal `"webm"`.

/// Maximum number of sibling boxes inspected at any container level.
const MAX_BOXES: usize = 512;
/// Maximum byte length of an EBML header payload.
const MAX_EBML_HEADER: usize = 64 * 1_024;
/// Maximum number of elements inspected inside an EBML header.
const MAX_EBML_ELEMENTS: usize = 64;

/// What a video is by its container structure alone: `"mp4"`, `"mov"`, or `"webm"`.
pub(crate) fn video_type(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return parse_webm(data);
    }
    parse_isobmff(data)
}

/// One parsed ISO BMFF box slice inside `data[..end]`.
struct BoxHeader<'a> {
    kind: &'a [u8; 4],
    payload: &'a [u8],
    next: usize,
}

fn read_box(data: &[u8], pos: usize, end: usize) -> Option<BoxHeader<'_>> {
    if end > data.len() || pos > end || end - pos < 8 {
        return None;
    }
    let size32 = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
    let kind: &[u8; 4] = data[pos + 4..pos + 8].try_into().ok()?;
    let (header_len, box_size) = if size32 == 1 {
        if end - pos < 16 {
            return None;
        }
        let size64 = u64::from_be_bytes([
            data[pos + 8],
            data[pos + 9],
            data[pos + 10],
            data[pos + 11],
            data[pos + 12],
            data[pos + 13],
            data[pos + 14],
            data[pos + 15],
        ]);
        let size = usize::try_from(size64).ok()?;
        if size < 16 {
            return None;
        }
        (16usize, size)
    } else if size32 == 0 {
        (8usize, end - pos)
    } else {
        let size = usize::try_from(size32).ok()?;
        if size < 8 {
            return None;
        }
        (8usize, size)
    };
    let next = pos.checked_add(box_size)?;
    if next > end {
        return None;
    }
    Some(BoxHeader {
        kind,
        payload: &data[pos + header_len..next],
        next,
    })
}

fn parse_isobmff(data: &[u8]) -> Option<&'static str> {
    let first = read_box(data, 0, data.len())?;
    if first.kind != b"ftyp" || first.payload.len() < 8 {
        return None;
    }
    let major: &[u8; 4] = first.payload[0..4].try_into().ok()?;
    let format = if major == b"qt  " {
        "mov"
    } else if is_mp4_brand(major) {
        "mp4"
    } else {
        return None;
    };
    // Walk top-level boxes after `ftyp` looking for `moov` with a `vide` track.
    let mut pos = first.next;
    let mut seen = 0usize;
    while pos < data.len() && seen < MAX_BOXES {
        let header = read_box(data, pos, data.len())?;
        if header.kind == b"moov" && moov_has_video_track(header.payload) {
            return Some(format);
        }
        pos = header.next;
        seen += 1;
    }
    None
}

fn is_mp4_brand(brand: &[u8; 4]) -> bool {
    matches!(
        brand,
        b"isom"
            | b"iso2"
            | b"iso3"
            | b"iso4"
            | b"iso5"
            | b"iso6"
            | b"mp41"
            | b"mp42"
            | b"avc1"
            | b"M4V "
            | b"M4VP"
            | b"dash"
            | b"MSNV"
            | b"3gp4"
            | b"3gp5"
            | b"3gp6"
            | b"3gp7"
            | b"3g2a"
    )
}

fn moov_has_video_track(moov: &[u8]) -> bool {
    let mut pos = 0usize;
    let mut seen = 0usize;
    while pos < moov.len() && seen < MAX_BOXES {
        let Some(header) = read_box(moov, pos, moov.len()) else {
            return false;
        };
        if header.kind == b"trak" && trak_has_video_handler(header.payload) {
            return true;
        }
        pos = header.next;
        seen += 1;
    }
    false
}

fn trak_has_video_handler(trak: &[u8]) -> bool {
    let mut pos = 0usize;
    let mut seen = 0usize;
    while pos < trak.len() && seen < MAX_BOXES {
        let Some(header) = read_box(trak, pos, trak.len()) else {
            return false;
        };
        if header.kind == b"mdia" && mdia_has_video_handler(header.payload) {
            return true;
        }
        pos = header.next;
        seen += 1;
    }
    false
}

fn mdia_has_video_handler(mdia: &[u8]) -> bool {
    let mut pos = 0usize;
    let mut seen = 0usize;
    while pos < mdia.len() && seen < MAX_BOXES {
        let Some(header) = read_box(mdia, pos, mdia.len()) else {
            return false;
        };
        // `hdlr` FullBox payload: version(1) + flags(3) + pre_defined/component_type(4) + handler_type(4).
        if header.kind == b"hdlr" && header.payload.len() >= 12 && &header.payload[8..12] == b"vide"
        {
            return true;
        }
        pos = header.next;
        seen += 1;
    }
    false
}

/// Read an EBML VINT data size (marker bit stripped). Rejects unknown (all-1s) sizes.
fn read_ebml_size(data: &[u8], pos: usize, end: usize) -> Option<(usize, usize)> {
    let first = *data.get(pos)?;
    if first == 0 || pos >= end {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || pos.checked_add(len)? > end {
        return None;
    }
    let mask = if len == 8 { 0 } else { (1u8 << (8 - len)) - 1 };
    let mut value = u64::from(first & mask);
    for byte in &data[pos + 1..pos + len] {
        value = (value << 8) | u64::from(*byte);
    }
    let unknown = (1u64 << (7 * len)) - 1;
    if value == unknown {
        return None;
    }
    let size = usize::try_from(value).ok()?;
    Some((size, pos + len))
}

/// Read an EBML Element ID (1..=4 bytes, marker bit kept).
fn read_ebml_id(data: &[u8], pos: usize, end: usize) -> Option<(u32, usize)> {
    let first = *data.get(pos)?;
    if first == 0 || pos >= end {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 4 || pos.checked_add(len)? > end {
        return None;
    }
    let mut id = 0u32;
    for byte in &data[pos..pos + len] {
        id = (id << 8) | u32::from(*byte);
    }
    Some((id, pos + len))
}

fn parse_webm(data: &[u8]) -> Option<&'static str> {
    if !data.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return None;
    }
    let (header_size, payload_start) = read_ebml_size(data, 4, data.len())?;
    if header_size > MAX_EBML_HEADER {
        return None;
    }
    let header_end = payload_start.checked_add(header_size)?;
    if header_end > data.len() {
        return None;
    }
    let mut pos = payload_start;
    let mut seen = 0usize;
    let mut is_webm = false;
    while pos < header_end && seen < MAX_EBML_ELEMENTS {
        let (id, after_id) = read_ebml_id(data, pos, header_end)?;
        let (size, elem_start) = read_ebml_size(data, after_id, header_end)?;
        let elem_end = elem_start.checked_add(size)?;
        if elem_end > header_end {
            return None;
        }
        if id == 0x4282 {
            let mut doc_type = &data[elem_start..elem_end];
            while let Some(trimmed) = doc_type.strip_suffix(b"\0") {
                doc_type = trimmed;
            }
            if doc_type != b"webm" {
                return None;
            }
            is_webm = true;
        }
        pos = elem_end;
        seen += 1;
    }
    (pos == header_end && is_webm).then_some("webm")
}

#[cfg(test)]
pub(crate) mod test_fixtures {
    pub(crate) fn box_bytes(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let size = (8 + payload.len()) as u32;
        let mut out = Vec::with_capacity(size as usize);
        out.extend_from_slice(&size.to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out
    }

    pub(crate) fn isobmff(major: &[u8; 4], handler: Option<&[u8; 4]>) -> Vec<u8> {
        let mut ftyp_payload = Vec::with_capacity(12);
        ftyp_payload.extend_from_slice(major);
        ftyp_payload.extend_from_slice(&0u32.to_be_bytes());
        ftyp_payload.extend_from_slice(major);
        let mut out = box_bytes(b"ftyp", &ftyp_payload);
        if let Some(handler) = handler {
            let mut hdlr_payload = vec![0u8; 12];
            hdlr_payload[8..12].copy_from_slice(handler);
            let hdlr = box_bytes(b"hdlr", &hdlr_payload);
            let mdia = box_bytes(b"mdia", &hdlr);
            let trak = box_bytes(b"trak", &mdia);
            let moov = box_bytes(b"moov", &trak);
            out.extend_from_slice(&moov);
        }
        out
    }

    pub(crate) fn mp4() -> Vec<u8> {
        isobmff(b"isom", Some(b"vide"))
    }

    pub(crate) fn mov() -> Vec<u8> {
        isobmff(b"qt  ", Some(b"vide"))
    }

    pub(crate) fn webm() -> Vec<u8> {
        ebml_with_doctype(b"webm")
    }

    pub(crate) fn ebml_with_doctype(doc_type: &[u8]) -> Vec<u8> {
        assert!(doc_type.len() < 120);
        let mut body = Vec::new();
        body.extend_from_slice(&[0x42, 0x82, 0x80 | doc_type.len() as u8]);
        body.extend_from_slice(doc_type);
        let mut out = vec![0x1A, 0x45, 0xDF, 0xA3, 0x80 | body.len() as u8];
        out.extend_from_slice(&body);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::test_fixtures::{box_bytes, ebml_with_doctype, isobmff, mov, mp4, webm};
    use super::*;

    #[test]
    fn accepts_valid_mp4_mov_and_webm_containers() {
        assert_eq!(video_type(&mp4()), Some("mp4"));
        assert_eq!(video_type(&isobmff(b"mp42", Some(b"vide"))), Some("mp4"));
        assert_eq!(video_type(&isobmff(b"avc1", Some(b"vide"))), Some("mp4"));
        assert_eq!(video_type(&mov()), Some("mov"));
        assert_eq!(video_type(&webm()), Some("webm"));
        // MP4 with audio track before video track and an mdat box before moov.
        let mut multi = box_bytes(b"ftyp", b"isom\x00\x00\x00\x00isom");
        multi.extend_from_slice(&box_bytes(b"mdat", &[0xAA; 64]));
        let mut sound_hdlr = vec![0u8; 12];
        sound_hdlr[8..12].copy_from_slice(b"soun");
        let audio_trak = box_bytes(
            b"trak",
            &box_bytes(b"mdia", &box_bytes(b"hdlr", &sound_hdlr)),
        );
        let mut video_hdlr = vec![0u8; 12];
        video_hdlr[8..12].copy_from_slice(b"vide");
        let video_trak = box_bytes(
            b"trak",
            &box_bytes(b"mdia", &box_bytes(b"hdlr", &video_hdlr)),
        );
        let mut moov_body = audio_trak;
        moov_body.extend_from_slice(&video_trak);
        multi.extend_from_slice(&box_bytes(b"moov", &moov_body));
        assert_eq!(video_type(&multi), Some("mp4"));
    }

    #[test]
    fn rejects_non_video_and_malformed_containers() {
        // Audio-only and image-only ISO BMFF (even with isom/qt brands!).
        assert_eq!(video_type(&isobmff(b"isom", Some(b"soun"))), None);
        assert_eq!(video_type(&isobmff(b"qt  ", Some(b"soun"))), None);
        assert_eq!(video_type(&isobmff(b"isom", Some(b"pict"))), None);
        // ftyp alone with no moov/vide track.
        assert_eq!(video_type(&isobmff(b"isom", None)), None);
        assert_eq!(video_type(&isobmff(b"qt  ", None)), None);
        // Image and audio brands even with a forged vide track.
        for bad_brand in [b"heic", b"avif", b"M4A ", b"jp2 "] {
            assert_eq!(video_type(&isobmff(bad_brand, Some(b"vide"))), None);
        }
        // Truncated ftyp box (declares 32 bytes, buffer has 20).
        let mut truncated_ftyp = mp4();
        truncated_ftyp[3] = 32;
        assert_eq!(video_type(&truncated_ftyp[..20]), None);
        // Truncated moov box.
        let full = mp4();
        assert_eq!(video_type(&full[..full.len() - 1]), None);
        // Matroska (.mkv) EBML header.
        assert_eq!(video_type(&ebml_with_doctype(b"matroska")), None);
        // Truncated EBML header (declares 31 bytes, only 7 present).
        let truncated_ebml = b"\x1A\x45\xDF\xA3\x9F\x42\x82\x84webm";
        assert_eq!(video_type(truncated_ebml), None);
        // Minimal EBML prefix without DocType.
        assert_eq!(video_type(b"\x1A\x45\xDF\xA3\x80"), None);
        assert_eq!(video_type(b"\x1A\x45\xDF\xA3\x01\x02"), None);
        // Raw "webm" bytes inside a Void (0xEC) element, not DocType (0x4282).
        let void_webm = b"\x1A\x45\xDF\xA3\x86\xEC\x84webm";
        assert_eq!(video_type(void_webm), None);
        // Plain non-video inputs.
        for other in [&b""[..], b"\x89PNG\r\n", b"<html></html>"] {
            assert_eq!(video_type(other), None);
        }
    }
}
