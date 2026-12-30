// Added for Aere Agents.
//! Several PDFs of Chrome's as one: each keeps its objects, with other
//! numbers, and its own list of pages, under one that has them all. It reads
//! only what Chrome writes (a plain table of its objects, no compressed ones),
//! and gives nothing for anything else.

use std::fmt::Write as _;
use std::ops::Range;

/// One of them.
struct Paper<'a> {
    data: &'a [u8],
    /// Where each object begins, by its number. 0: there is none.
    objects: Vec<usize>,
    /// The number of its list of pages, and how many it has.
    pages: usize,
    count: usize,
}

const SPACE: &[u8] = b" \t\r\n\x0c\0";

fn is_word(byte: u8) -> bool {
    !SPACE.contains(&byte) && !b"()<>[]{}/%".contains(&byte)
}

fn find(data: &[u8], what: &[u8]) -> Option<usize> {
    data.windows(what.len()).position(|here| here == what)
}

fn spaces(data: &[u8], at: usize) -> usize {
    let rest = data.get(at..).unwrap_or_default();
    at + rest.iter().take_while(|byte| SPACE.contains(byte)).count()
}

/// The word after the spaces at `at`.
fn word(data: &[u8], at: usize) -> Option<Range<usize>> {
    let from = spaces(data, at);
    let long = data.get(from..)?.iter().take_while(|byte| is_word(**byte));
    let to = from + long.count();
    (to > from).then_some(from..to)
}

fn number(data: &[u8], at: usize) -> Option<(usize, usize)> {
    let word = word(data, at)?;
    let digits = std::str::from_utf8(&data[word.clone()]).ok()?;
    let is_plain = digits.len() < 12 && digits.bytes().all(|byte| byte.is_ascii_digit());
    Some((is_plain.then(|| digits.parse().ok())??, word.end))
}

/// The number that `name` ("/Root") has in `data`, or that it points to.
fn value(data: &[u8], name: &[u8]) -> Option<usize> {
    let mut at = 0;
    loop {
        at += find(data.get(at..)?, name)? + name.len();
        // (Not "/Length1".)
        if data.get(at).is_some_and(|next| !is_word(*next)) {
            return Some(number(data, at)?.0);
        }
    }
}

/// Where the text in brackets that begins at `at` ends.
fn text_ends(data: &[u8], at: usize) -> Option<usize> {
    let (mut deep, mut at) = (0usize, at);
    loop {
        match data.get(at)? {
            b'\\' => at += 1,
            b'(' => deep += 1,
            b')' => deep = deep.checked_sub(1)?,
            _ => {}
        }
        at += 1;
        if deep == 0 {
            return Some(at);
        }
    }
}

/// The object that begins at `at` (after its "7 0 obj"), up to its stream or
/// its end, and its stream.
fn object(data: &[u8], at: usize) -> Option<(Range<usize>, Option<Range<usize>>)> {
    let from = at;
    let mut at = at;
    loop {
        match *data.get(at)? {
            b'(' => at = text_ends(data, at)?,
            // (A name may be called anything.)
            b'/' => {
                at = word(data, at + 1)
                    .filter(|it| it.start == at + 1)
                    .map_or(at + 1, |it| it.end)
            }
            byte if is_word(byte) => {
                let word = word(data, at)?;
                match &data[word.clone()] {
                    b"endobj" => return Some((from..at, None)),
                    b"stream" => {
                        let body = from..at;
                        // (Chrome writes how long it is right there.)
                        let long = value(&data[body.clone()], b"/Length")?;
                        let end = data[word.end..].iter().position(|byte| *byte == b'\n')?;
                        let start = word.end + end + 1;
                        let stream = start..start.checked_add(long)?;
                        let after = self::word(data, stream.end)?;
                        (data.get(after)? == b"endstream").then_some(())?;
                        return Some((body, Some(stream)));
                    }
                    _ => at = word.end,
                }
            }
            _ => at += 1,
        }
    }
}

/// `body` with every "7 0 R" pointing `by` further.
fn moved(body: &[u8], by: usize) -> Option<Vec<u8>> {
    let (mut out, mut at) = (Vec::with_capacity(body.len() + 64), 0);
    while at < body.len() {
        let next = match body[at] {
            b'(' => text_ends(body, at)?,
            b'/' => {
                let name = word(body, at + 1).filter(|it| it.start == at + 1);
                name.map_or(at + 1, |it| it.end)
            }
            byte if is_word(byte) => {
                let points = number(body, at).and_then(|(of, end)| {
                    let (0, end) = number(body, end)? else {
                        return None;
                    };
                    let is = word(body, end)?;
                    (&body[is.clone()] == b"R").then_some((of, is.end))
                });
                if let Some((of, end)) = points {
                    out.extend_from_slice(format!("{} 0 R", of + by).as_bytes());
                    at = end;
                    continue;
                }
                word(body, at)?.end
            }
            _ => at + 1,
        };
        out.extend_from_slice(&body[at..next]);
        at = next;
    }
    Some(out)
}

impl<'a> Paper<'a> {
    fn read(data: &'a [u8]) -> Option<Self> {
        data.starts_with(b"%PDF-").then_some(())?;
        let end = data.len().saturating_sub(1_024);
        let last = data[end..]
            .windows(9)
            .rposition(|here| here == b"startxref")?;
        let (table, _) = number(data, end + last + 9)?;
        let first = word(data, table)?;
        (&data[first.clone()] == b"xref").then_some(())?;
        let (mut at, mut objects) = (first.end, Vec::new());
        while let Some((from, end)) = number(data, at) {
            let (many, end) = number(data, end)?;
            at = end;
            // (No table is longer than its file.)
            let to = from.checked_add(many).filter(|to| *to <= data.len())?;
            if objects.len() < to {
                objects.resize(to, 0);
            }
            for place in &mut objects[from..to] {
                let (starts, end) = number(data, at)?;
                let (_, end) = number(data, end)?;
                let kind = word(data, end)?;
                if &data[kind.clone()] == b"n" {
                    *place = starts;
                }
                at = kind.end;
            }
        }
        let trailer = data.get(at..)?;
        find(trailer, b"/Prev").is_none().then_some(())?;
        let root = value(trailer, b"/Root")?;
        let mut paper = Self {
            data,
            objects,
            pages: 0,
            count: 0,
        };
        let (root, _) = paper.object(root)?;
        paper.pages = value(&data[root], b"/Pages")?;
        let (pages, _) = paper.object(paper.pages)?;
        paper.count = value(&data[pages], b"/Count")?;
        Some(paper)
    }

    fn object(&self, id: usize) -> Option<(Range<usize>, Option<Range<usize>>)> {
        let at = *self.objects.get(id)?;
        let (its, end) = number(self.data, at)?;
        let (_, end) = number(self.data, end)?;
        let begins = word(self.data, end)?;
        (at > 0 && its == id && &self.data[begins.clone()] == b"obj").then_some(())?;
        object(self.data, begins.end)
    }
}

/// All pages of `papers`, in that order. `None`: one can't be read.
pub(crate) fn joined(papers: &[Vec<u8>]) -> Option<Vec<u8>> {
    let mut whole = b"%PDF-1.4\n%\xD3\xEB\xE9\xE1\n".to_vec();
    // 1 is what it begins with, 2 the list of all pages.
    let (mut places, mut kids, mut count) = (vec![0usize; 3], String::new(), 0);
    for data in papers {
        let paper = Paper::read(data)?;
        let by = places.len() - 1;
        write!(kids, "{} 0 R ", paper.pages + by).ok()?;
        count += paper.count;
        for id in 1..paper.objects.len() {
            if paper.objects[id] == 0 {
                places.push(0);
                continue;
            }
            let (body, stream) = paper.object(id)?;
            let mut body = moved(&data[body], by)?;
            if id == paper.pages {
                let at = find(&body, b"<<")? + 2;
                body.splice(at..at, *b" /Parent 2 0 R ");
            }
            places.push(whole.len());
            whole.extend_from_slice(format!("{} 0 obj", id + by).as_bytes());
            whole.extend_from_slice(&body);
            if let Some(stream) = stream {
                whole.extend_from_slice(b"stream\n");
                whole.extend_from_slice(&data[stream]);
                whole.extend_from_slice(b"\nendstream\n");
            }
            whole.extend_from_slice(b"endobj\n");
        }
    }
    places[1] = whole.len();
    whole.extend_from_slice(b"1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n");
    places[2] = whole.len();
    let pages = format!("2 0 obj\n<</Type /Pages /Count {count} /Kids [{kids}]>>\nendobj\n");
    whole.extend_from_slice(pages.as_bytes());
    let table = whole.len();
    let mut end = format!("xref\n0 {}\n0000000000 65535 f \n", places.len());
    for place in &places[1..] {
        let (kind, of) = if *place == 0 { ('f', 65_535) } else { ('n', 0) };
        writeln!(end, "{place:010} {of:05} {kind} ").ok()?;
    }
    write!(
        end,
        "trailer\n<</Size {} /Root 1 0 R>>\nstartxref\n{table}\n%%EOF\n",
        places.len()
    )
    .ok()?;
    whole.extend_from_slice(end.as_bytes());
    Some(whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Chrome writes it. `objects`: from 1 on.
    fn paper(objects: &[&str], root: usize) -> Vec<u8> {
        let mut data = b"%PDF-1.4\n%\xD3\xEB\xE9\xE1\n".to_vec();
        let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
        for (at, object) in objects.iter().enumerate() {
            table += &format!("{:010} 00000 n \n", data.len());
            data.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", at + 1).as_bytes());
        }
        let starts = data.len();
        data.extend_from_slice(table.as_bytes());
        let end = format!(
            "trailer\n<</Size {}\n/Root {root} 0 R\n/Info 1 0 R>>\nstartxref\n{starts}\n%%EOF\n",
            objects.len() + 1
        );
        data.extend_from_slice(end.as_bytes());
        data
    }

    fn page(words: &str) -> Vec<u8> {
        let text = format!(
            "<</Length1 7\n/Filter /None\n/Length {}>> stream\n{words}\nendstream",
            words.len()
        );
        let title = r"<</Title (4 0 R \) endobj 2 0 R)>>";
        paper(
            &[
                title,
                "<</Type /Page\n/Rect [1 0 2 0]\n/A#205 0\n/Contents 4 0 R\n/Parent 3 0 R>>",
                "<</Type /Pages\n/Count 1\n/Kids [2 0 R]>>",
                &text,
                "<</Type /Catalog\n/Pages 3 0 R>>",
            ],
            5,
        )
    }

    #[test]
    fn pages_of_several_are_one_after_the_other() {
        // (What a page says may look like anything.)
        let hostile = "9 0 R endstream endobj 3 0 obj";
        let whole = joined(&[page("One"), page(hostile)]).unwrap();
        let read = Paper::read(&whole).unwrap();
        assert_eq!((read.pages, read.count, read.objects.len()), (2, 2, 13));
        let said = |id: usize| {
            let (body, stream) = read.object(id).unwrap();
            let text = |range: Range<usize>| String::from_utf8_lossy(&whole[range]).into_owned();
            (text(body), stream.map(text))
        };
        assert!(said(2).0.contains("/Kids [5 0 R 10 0 R ]"));
        assert!(said(10).0.contains("/Parent 2 0 R") && said(10).0.contains("/Kids [9 0 R]"));
        assert!(said(9).0.contains("/Contents 11 0 R\n/Parent 10 0 R"));
        assert!(said(9).0.contains("/Rect [1 0 2 0]\n/A#205 0\n"));
        assert_eq!(said(11).1.as_deref(), Some(hostile));
        assert!(said(8).0.contains(r"(4 0 R \) endobj 2 0 R)"));
    }

    #[test]
    fn what_isnt_chromes_gives_nothing() {
        let good = page("One");
        for cut in 0..good.len() {
            // (All but the last line is enough.)
            let is_enough = cut + b"\n%%EOF\n".len() >= good.len();
            assert!(joined(&[good[..cut].to_vec()]).is_none() || is_enough);
        }
        for at in 0..good.len() {
            let mut bad = good.clone();
            bad[at] = b'(';
            let _ = joined(&[bad]);
        }
        assert!(joined(&[b"%PDF-1.5 startxref 99999999999999999999".to_vec()]).is_none());
    }
}
