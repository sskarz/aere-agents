//! An SVG without what could run in it. It is only ever shown in an `<img>`, which runs nothing: this is the second lock.

/// `svg` without scripts, foreign objects and event handlers, whatever their namespace prefix, and without `javascript:` addresses, also
/// where letters are written as character entities. A space stays for each, so that what stood around it doesn't become one itself. One pass, so that no file can make it slow. (No text: nothing is left of it.)
pub(crate) fn stripped(svg: &[u8]) -> Vec<u8> {
    if std::str::from_utf8(svg).is_err() {
        return Vec::new();
    }
    let mut kept = Vec::with_capacity(svg.len());
    let mut at = 0;
    // A quotation mark that has no partner further on.
    let mut unclosed = [false; 2];
    while at < svg.len() {
        if svg[at] == b'<'
            && let Some(name) = ["script", "foreignobject"]
                .into_iter()
                .find(|name| starts(svg, local_name(svg, at + 1), name))
        {
            let Some(end) = position(svg, at, b'>') else {
                break;
            };
            at = end + 1;
            kept.push(b' ');
            if svg[end - 1] == b'/' {
                continue;
            }
            // Up to its closing tag. With none, the rest of the file goes.
            while at < svg.len()
                && !(starts(svg, at, "</") && starts(svg, local_name(svg, at + 2), name))
            {
                at += 1;
            }
            at = position(svg, at, b'>').map_or(svg.len(), |end| end + 1);
            continue;
        }
        if starts(svg, at, "<!entity") {
            let end = declaration_end(svg, at);
            if names_a_namespace(&svg[at..end]) {
                kept.extend_from_slice(&svg[at..end]);
            } else {
                kept.push(b' ');
            }
            at = end;
            continue;
        }
        let is_apart = kept
            .last()
            .is_some_and(|last| is_space(&[*last], 0) || b"\"'/".contains(last));
        if is_apart && let Some(end) = handler_end(svg, at, &mut unclosed) {
            at = end;
            kept.push(b' ');
            continue;
        }
        if let Some(end) = script_address_end(svg, at) {
            kept.extend_from_slice(b"removed:");
            at = end;
            continue;
        }
        kept.push(svg[at]);
        at += 1;
    }
    kept
}

/// Whether `word` (lowercase ASCII) stands at `at`, in any case.
pub(crate) fn starts(text: &[u8], at: usize, word: &str) -> bool {
    text.get(at..)
        .and_then(|rest| rest.get(..word.len()))
        .is_some_and(|here| here.eq_ignore_ascii_case(word.as_bytes()))
}

fn position(text: &[u8], from: usize, byte: u8) -> Option<usize> {
    text.get(from..)?
        .iter()
        .position(|here| *here == byte)
        .map(|found| from + found)
}

fn is_space(text: &[u8], at: usize) -> bool {
    matches!(
        text.get(at),
        Some(b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r')
    )
}

/// Whether an entity's declaration is what drawing programs write, `<!ENTITY ns_svg "http://www.w3.org/2000/svg">`. Any other could be a
/// piece of a script or of an address in disguise.
fn names_a_namespace(declaration: &[u8]) -> bool {
    let mut parts = declaration["<!entity".len()..]
        .split(|byte| byte.is_ascii_whitespace())
        .filter(|part| !part.is_empty());
    let (Some(name), Some(value), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let is_plain = |text: &[u8]| {
        text.iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-./:#".contains(byte))
    };
    let Some(value) = value.strip_suffix(b">") else {
        return false;
    };
    let (Some(quote), Some(last)) = (value.first(), value.last()) else {
        return false;
    };
    value.len() > 2
        && quote == last
        && b"\"'".contains(quote)
        && is_plain(name)
        && is_plain(&value[1..value.len() - 1])
        && (starts(value, 1, "http://") || starts(value, 1, "https://"))
}

/// Where the declaration that starts at `at` ends: at the first ">" that isn't inside quotation marks.
fn declaration_end(text: &[u8], mut at: usize) -> usize {
    let mut open = None;
    while let Some(byte) = text.get(at) {
        at += 1;
        match (open, byte) {
            (None, b'>') => return at,
            (None, b'"' | b'\'') => open = Some(*byte),
            (Some(quote), byte) if quote == *byte => open = None,
            _ => {}
        }
    }
    at
}

/// Where the name of a tag that starts at `at` goes on after its namespace prefix ("svg:script").
fn local_name(text: &[u8], at: usize) -> usize {
    let (mut at, mut name) = (at, at);
    while at < text.len() && !is_space(text, at) && !b"<>/=&".contains(&text[at]) {
        if text[at] == b':' {
            name = at + 1;
        }
        at += 1;
    }
    name
}

/// Where the event handler (`onload="…"`) that begins at `start` ends.
fn handler_end(svg: &[u8], start: usize, unclosed: &mut [bool; 2]) -> Option<usize> {
    if !starts(svg, start, "on") {
        return None;
    }
    let mut at = start + 2;
    let name = at;
    while svg.get(at).is_some_and(u8::is_ascii_alphabetic) {
        at += 1;
    }
    if at == name {
        return None;
    }
    while is_space(svg, at) {
        at += 1;
    }
    if svg.get(at) != Some(&b'=') {
        return None;
    }
    at += 1;
    while is_space(svg, at) {
        at += 1;
    }
    let quote = *svg.get(at).filter(|byte| b"\"'".contains(byte))?;
    let kind = usize::from(quote == b'\'');
    if unclosed[kind] {
        return None;
    }
    let end = position(svg, at + 1, quote);
    unclosed[kind] = end.is_none();
    end.map(|end| end + 1)
}

/// Where the "javascript:" that starts at `index` ends: in any case, with letters written as character entities, and with the tabs and line
/// breaks an address may hold.
fn script_address_end(svg: &[u8], index: usize) -> Option<usize> {
    let mut at = index;
    for (place, letter) in b"javascript:".iter().enumerate() {
        loop {
            let (value, next) = if *svg.get(at)? == b'&' {
                entity(svg, at)
            } else {
                (u32::from(svg[at]), at + 1)
            };
            at = next;
            if place > 0 && matches!(value, 0x09 | 0x0A | 0x0D) {
                continue;
            }
            if value > 0x7F || !(value as u8).eq_ignore_ascii_case(letter) {
                return None;
            }
            break;
        }
    }
    Some(at)
}

/// The character that the entity at `index` (an "&") stands for, and where it ends. The "&" itself when it is none.
fn entity(svg: &[u8], index: usize) -> (u32, usize) {
    for (name, value) in [("&colon;", 0x3A), ("&tab;", 0x09), ("&newline;", 0x0A)] {
        if starts(svg, index, name) {
            return (value, index + name.len());
        }
    }
    if svg.get(index + 1) != Some(&b'#') {
        return (0x26, index + 1);
    }
    let is_hex = matches!(svg.get(index + 2), Some(b'x' | b'X'));
    let digits = index + 2 + usize::from(is_hex);
    let base = if is_hex { 16 } else { 10 };
    let (mut at, mut value) = (digits, 0_u32);
    while let Some(digit) = svg
        .get(at)
        .and_then(|byte| char::from(*byte).to_digit(base))
    {
        value = (value * base + digit).min(0x11_0000);
        at += 1;
    }
    if at == digits {
        return (0x26, index + 1);
    }
    (value, at + usize::from(svg.get(at) == Some(&b';')))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(svg: &str) -> String {
        String::from_utf8(stripped(svg.as_bytes())).unwrap()
    }

    #[test]
    fn scripts_go_however_they_are_written() {
        assert_eq!(
            text("<svg><svg:script>evil()</svg:script><rect/></svg>"),
            "<svg> <rect/></svg>"
        );
        assert_eq!(
            text("<svg><X:SCRIPT href=\"a.js\"/><rect/></svg>"),
            "<svg> <rect/></svg>"
        );
        assert_eq!(
            text("<svg><s:foreignObject><p/></s:foreignObject></svg>"),
            "<svg> </svg>"
        );
        assert_eq!(text("<svg><script>evil()"), "<svg> ");
        assert_eq!(text("<svg><script"), "<svg>");
        assert_eq!(
            text("<rect onload=\"a()\" x='1'\tonclick = 'b()'/>"),
            "<rect   x='1'\t />"
        );
        for address in [
            "javascript:x()",
            "JavaScript:x()",
            "&#106;avascript:x()",
            "&#x6A;avascript&colon;x()",
            "java&#10;script&#58;x()",
            "&#0000106;ava\tscript:x()",
            "&#X6A;ava\rscript:x()",
            "java&Tab;scr&NewLine;ipt:x()",
        ] {
            assert_eq!(
                text(&format!("<a href=\"{address}\"/>")),
                "<a href=\"removed:x()\"/>",
                "{address}"
            );
        }
    }

    #[test]
    fn what_is_left_never_makes_a_new_one() {
        assert!(!text("<scr<script></script>ipt>evil()").contains("<script"));
        assert!(!text("javajavascript:script:x").contains("javascript:"));
        assert_eq!(text("<rect onload=\"\"onload=\"a()\"/>"), "<rect   />");
        assert!(!text("<scr onx=\"\"ipt>evil()</scr onx=\"\"ipt>").contains("<script"));
        assert!(!text("<scr<!entity x \"&\">ipt>").contains("<script"));
        assert!(!text("<svg on onx=\"\"load=\"a()\">").contains("onload"));
    }

    #[test]
    fn a_script_in_the_name_of_an_entity_goes() {
        for declared in [
            "\"&#60;script&#62;evil()&#60;/script&#62;\"",
            "'<a/>'",
            "% \"x\"",
            "\">&#60;\"",
            "\"javascript:\"",
            "\"java\"",
            "\"\"",
            "\"http://a' onload='b\"",
            "SYSTEM \"http://a\"",
        ] {
            let svg = format!("<!DOCTYPE svg [<!ENTITY x {declared}>]><svg>&x;</svg>");
            assert_eq!(text(&svg), "<!DOCTYPE svg [ ]><svg>&x;</svg>");
        }
        for unclosed in ["\"", "'http://a\""] {
            let svg = format!("<!DOCTYPE svg [<!ENTITY x {unclosed}>]><svg>&x;</svg>");
            assert!(!text(&svg).contains("ENTITY"));
        }
        let named = "<!DOCTYPE svg [<!ENTITY ns_svg \"http://www.w3.org/2000/svg\">]><svg xmlns=\"&ns_svg;\"/>";
        assert_eq!(text(named), named, "what drawing programs write");
    }

    #[test]
    fn an_ordinary_drawing_is_left_alone() {
        let plain = "<svg xmlns:xlink=\"http://www.w3.org/1999/xlink\"><text>a &amp; b &#106; java ünï on = it</text><use xlink:href=\"#a\"/></svg>";
        assert_eq!(text(plain), plain);
        assert_eq!(stripped(b"<svg>\xFF</svg>"), b"", "no text at all");
    }

    /// (If one of these took a time that grows with the square of its size, this would not end.)
    #[test]
    fn no_file_makes_it_slow() {
        for piece in [
            "<script",
            "<script>",
            "<foreignObject>",
            " on",
            " onload=\"",
            " onload  ",
            " onload='a'",
            "<a:",
            "&#",
            "j&#10;",
            "&#10;",
            "&#1",
            "<!ENTITY",
            "<!ENTITY \"",
            "</script",
            ":",
            "<",
        ] {
            for start in ["", "j", "<script>"] {
                let svg = start.to_owned() + &piece.repeat(crate::limits::SVG_BYTES / piece.len());
                assert!(stripped(svg.as_bytes()).len() <= 2 * svg.len());
            }
        }
    }

    #[test]
    fn a_handler_goes_however_it_is_set_off() {
        for handler in [
            "\nonload=\"a()\"",
            "\r\nONLOAD='a()'",
            "\tOnClick\n=\n\"a()\"",
            " onload=\"\"",
        ] {
            let left = text(&format!("<rect{handler}/>"));
            assert!(!left.contains('=') && left.starts_with("<rect"), "{left:?}");
        }
    }
}
