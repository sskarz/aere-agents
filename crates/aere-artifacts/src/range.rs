//! Bounded byte-range (`206 Partial Content` / `416`) and partial-slice serving for artifact media.

use std::borrow::Cow;

use crate::artifacts::{Look, file_slice, name_of};
use crate::payload::{Kind, is_safe_name};
use crate::problem::Problem;
use crate::serve::{Answer, Asked, OWN, Shown, mime};
use crate::store::Artifacts;

/// Cap video and open-ended HTTP byte-range responses so large videos never materialize whole.
const MAX_RANGE_BYTES: usize = 2 * 1_024 * 1_024;

/// A bounded slice of a served file, with its MIME type and full byte length.
#[derive(Clone, PartialEq, Eq)]
pub struct ServedPart {
    pub mime: &'static str,
    pub total: u64,
    pub data: Cow<'static, [u8]>,
}

fn is_raw_file(file: &str) -> bool {
    !OWN.contains(&file)
        && is_safe_name(file)
        && !matches!(mime(file), "text/html" | "text/css" | "image/svg+xml")
}

fn is_video_file(shown: &Shown, file: &str) -> bool {
    is_raw_file(file) && (shown.kind() == Kind::Video || mime(file).starts_with("video/"))
}

impl Artifacts {
    /// Like [`Artifacts::answer`], supporting HTTP `Range` (`206 Partial Content` / `416`)
    /// with bounded SQLite incremental BLOB reads so large videos are never materialized whole into
    /// memory (including on ordinary `GET` or ignored `Range` headers).
    pub fn answer_range(
        &self,
        shown: &Shown,
        method: &str,
        address: &str,
        range: Option<&str>,
    ) -> Result<Answer, Problem> {
        if method != "GET" {
            return Ok(Answer::Refused);
        }
        let file = match shown.asked(address) {
            Asked::File(file) => file,
            Asked::Nothing => {
                return Ok(Answer::Response(shown.response(
                    404,
                    "text/plain",
                    Cow::Borrowed(b""),
                )));
            }
            Asked::Library => return Ok(Answer::Library),
            Asked::Elsewhere => return Ok(Answer::Refused),
        };
        if let Some(spec) = range {
            let Some(meta) = self.served_part(shown, &file, 0, 0)? else {
                return Ok(Answer::Response(shown.response(
                    404,
                    "text/plain",
                    Cow::Borrowed(b""),
                )));
            };
            match parse_byte_range(spec, meta.total) {
                Err(()) => {
                    return Ok(Answer::Response(shown.response_with_headers(
                        416,
                        "text/plain",
                        Cow::Borrowed(b""),
                        vec![
                            ("Accept-Ranges", "bytes".into()),
                            ("Content-Range", format!("bytes */{}", meta.total)),
                        ],
                    )));
                }
                Ok(Some((start, end))) => {
                    return self.partial_response(shown, &file, start, end);
                }
                Ok(None) => {}
            }
        }
        if is_video_file(shown, &file) {
            let Some(part) = self.served_part(shown, &file, 0, MAX_RANGE_BYTES)? else {
                return Ok(Answer::Response(shown.response(
                    404,
                    "text/plain",
                    Cow::Borrowed(b""),
                )));
            };
            if part.total > MAX_RANGE_BYTES as u64 && !part.data.is_empty() {
                let actual_end = part.data.len() as u64 - 1;
                return Ok(Answer::Response(shown.response_with_headers(
                    206,
                    part.mime,
                    part.data,
                    vec![
                        ("Accept-Ranges", "bytes".into()),
                        (
                            "Content-Range",
                            format!("bytes 0-{actual_end}/{}", part.total),
                        ),
                    ],
                )));
            }
            return Ok(Answer::Response(shown.response_with_headers(
                200,
                part.mime,
                part.data,
                vec![("Accept-Ranges", "bytes".into())],
            )));
        }
        let file = self.served(shown, &file)?;
        Ok(Answer::Response(match file {
            Some((mime, body)) => shown.response_with_headers(
                200,
                mime,
                body,
                vec![("Accept-Ranges", "bytes".into())],
            ),
            None => shown.response(404, "text/plain", Cow::Borrowed(b"")),
        }))
    }

    fn partial_response(
        &self,
        shown: &Shown,
        file: &str,
        start: u64,
        mut end: u64,
    ) -> Result<Answer, Problem> {
        let max_end = start.saturating_add(MAX_RANGE_BYTES as u64 - 1);
        if end > max_end {
            end = max_end;
        }
        let want = usize::try_from(end - start + 1).unwrap_or(MAX_RANGE_BYTES);
        let Some(part) = self.served_part(shown, file, start, want)? else {
            return Ok(Answer::Response(shown.response(
                404,
                "text/plain",
                Cow::Borrowed(b""),
            )));
        };
        if part.data.is_empty() {
            return Ok(Answer::Response(shown.response_with_headers(
                416,
                "text/plain",
                Cow::Borrowed(b""),
                vec![
                    ("Accept-Ranges", "bytes".into()),
                    ("Content-Range", format!("bytes */{}", part.total)),
                ],
            )));
        }
        let actual_end = start + part.data.len() as u64 - 1;
        Ok(Answer::Response(shown.response_with_headers(
            206,
            part.mime,
            part.data,
            vec![
                ("Accept-Ranges", "bytes".into()),
                (
                    "Content-Range",
                    format!("bytes {start}-{actual_end}/{}", part.total),
                ),
            ],
        )))
    }

    /// Bounded slice `[from .. from + max_len]` of `file` as a view gets it, without loading raw
    /// binary blobs whole.
    pub fn served_part(
        &self,
        shown: &Shown,
        file: &str,
        from: u64,
        max_len: usize,
    ) -> Result<Option<ServedPart>, Problem> {
        if self.look(shown.artifact())? == Look::Gone {
            return Ok(None);
        }
        let (id, version) = (shown.artifact(), shown.files_of());
        if is_raw_file(file) {
            let Some(name) = name_of(&self.db, id, version, file)? else {
                return Ok(None);
            };
            let Some((total, slice)) = file_slice(&self.db, id, version, &name, from, max_len)?
            else {
                return Ok(None);
            };
            let data = if slice.is_empty() {
                Cow::Borrowed(&[][..])
            } else {
                Cow::Owned(slice)
            };
            return Ok(Some(ServedPart {
                mime: mime(&name),
                total,
                data,
            }));
        }
        let Some((mime, body)) = self.served(shown, file)? else {
            return Ok(None);
        };
        let total = body.len() as u64;
        let data = match usize::try_from(from).ok().and_then(|at| body.get(at..)) {
            Some(rest) if max_len > 0 => Cow::Owned(rest[..rest.len().min(max_len)].to_vec()),
            Some(_) | None => Cow::Borrowed(&[][..]),
        };
        Ok(Some(ServedPart { mime, total, data }))
    }
}

/// Parse a single HTTP `Range: bytes=…` header against `len`.
/// `Ok(None)` means ignore the header (not bytes / multi-range); `Err(())` means `416`.
fn parse_byte_range(header: &str, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = header.trim().strip_prefix("bytes=") else {
        return Ok(None);
    };
    if spec.contains(',') {
        return Ok(None);
    }
    let Some((start_str, end_str)) = spec.split_once('-') else {
        return Err(());
    };
    let (start_str, end_str) = (start_str.trim(), end_str.trim());
    let (start, end) = if start_str.is_empty() && end_str.is_empty() {
        return Err(());
    } else if start_str.is_empty() {
        let suffix: u64 = end_str.parse().map_err(|_| ())?;
        if suffix == 0 || len == 0 {
            return Err(());
        }
        (len.saturating_sub(suffix), len - 1)
    } else if end_str.is_empty() {
        let start: u64 = start_str.parse().map_err(|_| ())?;
        let last = len.checked_sub(1).ok_or(())?;
        (start, last)
    } else {
        let start: u64 = start_str.parse().map_err(|_| ())?;
        let end: u64 = end_str.parse().map_err(|_| ())?;
        let last = len.checked_sub(1).ok_or(())?;
        (start, end.min(last))
    };
    if start > end || start >= len {
        return Err(());
    }
    Ok(Some((start, end)))
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::serve::Origin;

    #[test]
    fn large_video_ordinary_get_and_ignored_range_stay_bounded() {
        let folder = tempfile::tempdir().unwrap();
        let mut all = Artifacts::open(&folder.path().join("a.db")).unwrap();
        let by = crate::Maker {
            place: crate::Place::Chats,
            chat: Uuid::from_u128(1),
            label: "chat".into(),
            agent: "claude".into(),
            earlier: vec![],
            turn_ms: None,
        };
        let mut mdat_payload = vec![0x5Au8; MAX_RANGE_BYTES + 4_096];
        let tail_marker = b"TAIL_MARKER_1234";
        let tail_start = mdat_payload.len() - tail_marker.len();
        mdat_payload[tail_start..].copy_from_slice(tail_marker);
        let mut bytes = crate::video::test_fixtures::mp4();
        bytes.extend_from_slice(&crate::video::test_fixtures::box_bytes(
            b"mdat",
            &mdat_payload,
        ));
        let total = bytes.len() as u64;
        assert!(total > MAX_RANGE_BYTES as u64);

        let payload = crate::Payload::single(Kind::Video, "video.mp4", bytes.clone()).unwrap();
        let id = Uuid::from_u128(42);
        all.create(id, "Large Clip", "", &payload, &by, 1).unwrap();
        let shown = all.show(id, 1, Origin::Web).unwrap().unwrap();
        let clip_url = format!("{}/video.mp4", shown.origin());
        let expected_range = format!("bytes 0-{}/{total}", MAX_RANGE_BYTES - 1);

        // Ordinary GET caps large video responses to a bounded 206 Partial Content chunk.
        let Answer::Response(ordinary) = all.answer(&shown, "GET", &clip_url).unwrap() else {
            panic!("expected 206 response on ordinary GET")
        };
        assert_eq!(ordinary.status, 206);
        assert_eq!(ordinary.body.len(), MAX_RANGE_BYTES);
        assert_eq!(ordinary.body.as_ref(), &bytes[..MAX_RANGE_BYTES]);
        assert!(
            ordinary
                .headers
                .iter()
                .any(|(k, v)| *k == "Content-Range" && v == &expected_range)
        );
        assert!(
            ordinary
                .headers
                .iter()
                .any(|(k, v)| *k == "Accept-Ranges" && v == "bytes")
        );

        // Ignored multi-range header also stays bounded to 206 Partial Content.
        let Answer::Response(multi) = all
            .answer_range(&shown, "GET", &clip_url, Some("bytes=0-10, 20-30"))
            .unwrap()
        else {
            panic!("expected 206 response on ignored multi-range")
        };
        assert_eq!(multi.status, 206);
        assert_eq!(multi.body.len(), MAX_RANGE_BYTES);
        assert_eq!(multi.body.as_ref(), &bytes[..MAX_RANGE_BYTES]);
        assert!(
            multi
                .headers
                .iter()
                .any(|(k, v)| *k == "Content-Range" && v == &expected_range)
        );

        // Open-ended Range from offset 0 caps at MAX_RANGE_BYTES.
        let Answer::Response(open) = all
            .answer_range(&shown, "GET", &clip_url, Some("bytes=0-"))
            .unwrap()
        else {
            panic!("expected 206 response on open-ended range")
        };
        assert_eq!(open.status, 206);
        assert_eq!(open.body.len(), MAX_RANGE_BYTES);

        // High-offset Range reads the tail incrementally via SQLite Blob I/O.
        let tail_range = format!("bytes={MAX_RANGE_BYTES}-");
        let Answer::Response(tail) = all
            .answer_range(&shown, "GET", &clip_url, Some(&tail_range))
            .unwrap()
        else {
            panic!("expected 206 response on tail range")
        };
        assert_eq!(tail.status, 206);
        assert_eq!(tail.body.as_ref(), &bytes[MAX_RANGE_BYTES..]);
        assert!(tail.body.ends_with(tail_marker));

        // Direct served_part at tail and at EOF.
        let end_part = all
            .served_part(&shown, "video.mp4", total - tail_marker.len() as u64, 16)
            .unwrap()
            .unwrap();
        assert_eq!(end_part.total, total);
        assert_eq!(end_part.data.as_ref(), tail_marker);
        let eof_part = all
            .served_part(&shown, "video.mp4", total, 16)
            .unwrap()
            .unwrap();
        assert_eq!(eof_part.total, total);
        assert!(eof_part.data.is_empty());
    }
}
