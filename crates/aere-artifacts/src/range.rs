//! Bounded byte-range (`206 Partial Content` / `416`) and partial-slice serving for artifact media.

use std::borrow::Cow;

use crate::artifacts::{Look, file_len, file_slice, name_of};
use crate::payload::is_safe_name;
use crate::problem::Problem;
use crate::serve::{Answer, Asked, OWN, Shown, mime};
use crate::store::Artifacts;

/// Cap open-ended HTTP byte-range responses (`Range: bytes=0-`) so large videos never materialize whole.
const MAX_RANGE_BYTES: usize = 2 * 1_024 * 1_024;

/// A bounded slice of a served file, with its MIME type and full byte length.
#[derive(Clone, PartialEq, Eq)]
pub struct ServedPart {
    pub mime: &'static str,
    pub total: u64,
    pub data: Cow<'static, [u8]>,
}

impl Artifacts {
    /// Like [`Artifacts::answer`], supporting HTTP `Range` (`206 Partial Content` / `416`)
    /// with bounded SQLite slice reads so large videos are never materialized whole into memory.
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
                Ok(Some((start, mut end))) => {
                    let max_end = start.saturating_add(MAX_RANGE_BYTES as u64 - 1);
                    if end > max_end {
                        end = max_end;
                    }
                    let want = usize::try_from(end - start + 1).unwrap_or(MAX_RANGE_BYTES);
                    let Some(part) = self.served_part(shown, &file, start, want)? else {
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
                    return Ok(Answer::Response(shown.response_with_headers(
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
                    )));
                }
                Ok(None) => {}
            }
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

    /// Bounded slice `[from .. from + max_len]` of `file` as a view gets it, without loading raw binary blobs whole.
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
        let is_raw = !OWN.contains(&file)
            && is_safe_name(file)
            && !matches!(mime(file), "text/html" | "text/css" | "image/svg+xml");
        if is_raw {
            let Some(name) = name_of(&self.db, id, version, file)? else {
                return Ok(None);
            };
            let Some(total) = file_len(&self.db, id, version, &name)? else {
                return Ok(None);
            };
            let take = if from >= total || max_len == 0 {
                0
            } else {
                usize::try_from((total - from).min(max_len as u64)).unwrap_or(max_len)
            };
            let data = if take == 0 {
                Cow::Borrowed(&[][..])
            } else {
                let Some(slice) = file_slice(&self.db, id, version, &name, from, take)? else {
                    return Ok(None);
                };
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
