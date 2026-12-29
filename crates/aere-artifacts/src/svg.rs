//! An SVG without what could run in it. Aere only ever shows it in an `<img>`, which runs nothing: this is the second lock. One that is saved
//! has no other.

/// Elements that run a script or hold a page.
const GONE: [&str; 6] = [
    "script",
    "foreignobject",
    "iframe",
    "frame",
    "object",
    "embed",
];

/// How often a drawing is gone through at most. (An honest one is clean after the first time.)
const PASSES: usize = 8;

/// `svg` without scripts, foreign objects, pages in it and event handlers, whatever their namespace prefix, and without `javascript:` addresses, also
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
            && let Some(name) = GONE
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
        if ["<!attlist", "<!element", "<!notation"]
            .into_iter()
            .any(|declared| starts(svg, at, declared))
        {
            // (A list of attributes can give an element a handler.)
            at = declaration_end(svg, at);
            kept.push(b' ');
            continue;
        }
        if starts(svg, at, "<!entity") {
            let end = declaration_end(svg, at);
            if is_plain_entity(&svg[at..end]) {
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
        if let Some((colon, end)) = script_address(svg, at) {
            // Without its colon it is no address, and still a word that somebody may read. (No other word instead: it could be part of a name.)
            kept.extend_from_slice(&svg[at..colon]);
            kept.push(b' ');
            at = end;
            continue;
        }
        kept.push(svg[at]);
        at += 1;
    }
    kept
}

/// The same for a file that a browser opens by itself. No header says there that it is UTF-8, so it says nothing else of itself either; and
/// no style sheet makes another page of it. What goes can leave a handler's name beside another one's value, so it is gone through until
/// nothing goes any more. One made to go on and on is left empty.
pub(crate) fn alone(svg: &[u8]) -> Vec<u8> {
    let text = as_text(svg);
    let mut text = &*text;
    while let Some((_, after)) = text
        .strip_prefix("<?xml")
        .filter(|rest| rest.starts_with([' ', '\t', '\n', '\r']))
        .and_then(|rest| rest.split_once("?>"))
    {
        text = after;
    }
    let mut left = text.as_bytes().to_vec();
    for _ in 0..PASSES {
        let less = stripped(&left);
        if less == left {
            let left = String::from_utf8_lossy(&left);
            return left.replace("<?xml-stylesheet", "<?no-stylesheet").into();
        }
        left = less;
    }
    Vec::new()
}

/// The text of a file: UTF-16 where it begins with its mark, UTF-8, else Latin-1. Without the characters that no XML may have: a browser
/// that takes the file for another encoding reads something else around them.
pub(crate) fn as_text(data: &[u8]) -> String {
    let data = data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data);
    let wide = |of: fn([u8; 2]) -> u16| {
        let units = data[2..].as_chunks().0.iter().copied().map(of);
        char::decode_utf16(units)
            .map(|one| one.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
    };
    let text: String = match data {
        [0xFF, 0xFE, ..] => wide(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => wide(u16::from_be_bytes),
        _ => std::str::from_utf8(data).map_or_else(
            |_| data.iter().copied().map(char::from).collect(),
            str::to_owned,
        ),
    };
    text.strip_prefix('\u{FEFF}')
        .unwrap_or(&text)
        .replace(|c| c < ' ' && !"\t\n\r".contains(c), "")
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

/// Whether an entity's declaration is a plain name for a plain text, as drawing programs write them (a namespace, a style): not one of tags
/// or other entities, and not a piece that "javascript:" could be put together from.
fn is_plain_entity(declaration: &[u8]) -> bool {
    let rest = declaration["<!entity".len()..].trim_ascii_start();
    let name = rest
        .iter()
        .position(u8::is_ascii_whitespace)
        .unwrap_or(rest.len());
    let rest = rest[name..].trim_ascii();
    let Some(value) = rest
        .strip_suffix(b">")
        .map(<[u8]>::trim_ascii_end)
        .filter(|value| value.len() > 1 && value[0] == value[value.len() - 1])
        .filter(|value| b"\"'".contains(&value[0]))
        .map(|value| &value[1..value.len() - 1])
    else {
        return false;
    };
    if declaration[1..].iter().any(|byte| b"<&%".contains(byte))
        || value.iter().any(|byte| b"\"'".contains(byte))
    {
        return false;
    }
    // (An animation takes a list of addresses with ";" between them, so each piece may be one, or the start or the end of one.)
    let is_list = value.contains(&b';');
    !value
        .split(|byte| *byte == b';')
        .filter(|piece| !(is_list && piece.trim_ascii().is_empty()))
        .any(is_part_of_script)
}

/// Whether "javascript:" is in an address's text, or could come to be with other text before or after it.
fn is_part_of_script(piece: &[u8]) -> bool {
    // (As an address is read: without line breaks, tabs and what doesn't show at its start.)
    let read: Vec<u8> = piece
        .iter()
        .filter(|byte| !b"\t\n\r".contains(byte))
        .skip_while(|byte| **byte <= b' ')
        .map(u8::to_ascii_lowercase)
        .collect();
    let script = b"javascript:";
    read.windows(script.len()).any(|here| here == script)
        || (0..script.len())
            .map(|from| &script[from..])
            .any(|end| end.starts_with(&read) || read.starts_with(end))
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

/// Where the colon of the "javascript:" that starts at `index` is, and where it ends: in any case, with letters written as character entities, and with the tabs and line
/// breaks an address may hold.
fn script_address(svg: &[u8], index: usize) -> Option<(usize, usize)> {
    let (mut at, mut letter_at) = (index, index);
    for (place, letter) in b"javascript:".iter().enumerate() {
        loop {
            letter_at = at;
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
    Some((letter_at, at))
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
        for (address, left) in [
            ("javascript:x()", "javascript x()"),
            ("JavaScript:x()", "JavaScript x()"),
            ("&#106;avascript:x()", "&#106;avascript x()"),
            ("&#x6A;avascript&colon;x()", "&#x6A;avascript x()"),
            ("java&#10;script&#58;x()", "java&#10;script x()"),
            ("&#0000106;ava\tscript:x()", "&#0000106;ava\tscript x()"),
            ("&#X6A;ava\rscript:x()", "&#X6A;ava\rscript x()"),
            (
                "java&Tab;scr&NewLine;ipt:x()",
                "java&Tab;scr&NewLine;ipt x()",
            ),
        ] {
            assert_eq!(
                text(&format!("<a href=\"{address}\"/>")),
                format!("<a href=\"{left}\"/>")
            );
        }
    }

    #[test]
    fn what_is_left_never_makes_a_new_one() {
        assert!(!text("<scr<script></script>ipt>evil()").contains("<script"));
        assert!(!text("javajavascript:script:x").contains("javascript:"));
        assert_eq!(text("<rect onload=\"\"onload=\"a()\"/>"), "<rect   />");
        for name in ["java&#10;script", "java\tscript", "&#106;avascript"] {
            let left = text(&format!("<{name}:script>evil()</{name}:script>"));
            assert!(!left.contains(":script"), "{left}");
        }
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
        for value in [
            "fill:none;stroke:#000000;",
            "fill:none; stroke:#000000; ",
            ";",
            "stroke:red",
            "#fff",
            "0 0 10 10",
            "none",
        ] {
            let named = format!("<!DOCTYPE svg [<!ENTITY st0 '{value}' >]><svg style=\"&st0;\"/>");
            assert_eq!(text(&named), named);
        }
        for piece in [
            "java",
            "JAVA",
            " java\nscript:a()",
            "script:a()",
            "s",
            "a",
            "t:",
            ":a()",
            "\t",
            "#a;javascript:a()",
            "#a; Java\tScript:a()",
            "#a;java",
            "#a;java;#b",
            "script:a();#a",
            "x javascript:a()",
        ] {
            let svg = format!("<!DOCTYPE svg [<!ENTITY x \"{piece}\">]><svg/>");
            assert_eq!(text(&svg), "<!DOCTYPE svg [ ]><svg/>", "{piece:?}");
        }
    }

    #[test]
    fn one_that_is_opened_by_itself_says_nothing_of_itself() {
        let alone = |svg: &[u8]| String::from_utf8(alone(svg)).unwrap();
        for (svg, left) in [
            ("<?xml version='1.0' encoding='x'?>\n<svg/>", "\n<svg/>"),
            ("\u{FEFF}<?xml?><svg/>", "<?xml?><svg/>"),
            (
                "<?xml-stylesheet href='#a'?><svg/>",
                "<?no-stylesheet href='#a'?><svg/>",
            ),
            (
                "<svg><![CDATA[<?php]]><g/></svg>",
                "<svg><![CDATA[<?php]]><g/></svg>",
            ),
            ("<svg>\u{e9}</svg>", "<svg>\u{e9}</svg>"),
        ] {
            assert_eq!(alone(svg.as_bytes()), left);
        }
        assert_eq!(alone(b"<svg>\xE9<g/></svg>"), "<svg>\u{e9}<g/></svg>");
        assert_eq!(alone(b"\xEF\xBB\xBF<svg>\xE9</svg>"), "<svg>\u{e9}</svg>");
        let twice = b"<?xml version='1.0'?><?xml version='1.0' encoding='x'?><svg/>";
        assert_eq!(alone(twice), "<svg/>");
        // A browser that went by what it said of itself read a script.
        let hidden = b"<?xml version='1.0' encoding='ISO-2022-JP'?><svg><scr\x1B(Bipt>a()</svg>";
        let left = alone(hidden);
        assert!(!left.contains("2022") && !left.contains('\x1B'), "{left:?}");
        let wide = |of: fn(u16) -> [u8; 2], text: &str| -> Vec<u8> {
            text.encode_utf16().flat_map(of).collect()
        };
        let script = "<svg><script>a()</script><g/>\u{e9}</svg>";
        for of in [u16::to_le_bytes, u16::to_be_bytes] {
            let marked = wide(of, &format!("\u{FEFF}{script}"));
            assert_eq!(alone(&marked), "<svg> <g/>\u{e9}</svg>");
            assert!(!alone(&wide(of, "<svg><script>a()</script></svg>")).contains("a()"));
        }
    }

    #[test]
    fn a_name_never_gets_the_value_of_what_went() {
        for split in [
            "onload onx=\"\"=\"a()\"",
            "onload= onx=\"\"\"a()\"",
            "onload<script/>=\"a()\"",
            "onload<!ATTLIST>=\"a()\"",
            "onload onx=\"\"<script/> ony=''=\"a()\"",
            "onload='<script/>' onload<script/> onx=\"\"='a()'",
        ] {
            let left = alone(format!("<svg {split}><g/></svg>").as_bytes());
            let left = String::from_utf8(left).unwrap();
            assert!(
                !left.contains("a()") && left.ends_with("><g/></svg>"),
                "{left}"
            );
        }
        // Each time one goes, the one around it is put together.
        let nested = |deep: usize| {
            let inner = (0..deep).fold("<script/>".to_owned(), |inner, _| {
                format!(" onx{inner}=\"\"")
            });
            alone(format!("<svg onload{inner}=\"a()\"/>").as_bytes())
        };
        assert_eq!(nested(PASSES - 3).trim_ascii_end(), b"<svg  />");
        assert_eq!(nested(PASSES), b"");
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
                let part = svg.get(..svg.len() / PASSES).unwrap_or_default();
                assert!(alone(part.as_bytes()).len() <= 2 * part.len());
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

    #[test]
    fn what_holds_a_page_or_gives_a_handler_goes() {
        assert_eq!(
            text("<!DOCTYPE svg [<!ATTLIST svg onload CDATA \"a('>')\">]><svg/>"),
            "<!DOCTYPE svg [ ]><svg/>"
        );
        for name in ["iframe", "Frame", "frameset", "object", "EMBED"] {
            let page = format!(
                "<svg><h:{name} srcdoc=\"&lt;script>a()\"/><h:{name} src='x'>a</h:{name}><rect/></svg>"
            );
            assert!(
                !text(&page).to_lowercase().contains(&name.to_lowercase()),
                "{}",
                text(&page)
            );
            assert!(text(&page).ends_with("<rect/></svg>"));
        }
    }
}
