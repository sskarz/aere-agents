// Changed for Aere Agents: new here.
use super::text::read;
use super::*;

/// The Markdown with its comments as `{words|address}`.
fn apart(text: &str) -> String {
    let text = set_apart(text).into_owned();
    let lines = text.split('\n').map(|line| {
        let Some(at) = line.find("<!--") else {
            return line.to_owned();
        };
        let all = read(&line[at..]).unwrap();
        let all = all.iter().map(|one| match &one.link {
            Some(link) => format!("{{{}|{}|{link}}}", one.words, one.target),
            None => format!("{{{}|{}}}", one.words, one.target),
        });
        format!("{}{}", &line[..at], all.collect::<String>())
    });
    lines.collect::<Vec<_>>().join("\n")
}

#[test]
fn pictures_stand_under_their_text() {
    for (text, is) in [
        ("no pictures", "no pictures"),
        ("![a](/x.png)", "{a|/x.png}\n"),
        ("Here: ![a](/x.png) nice", "Here: nice\n{a|/x.png}\n"),
        (
            "Two\n![a](1)\nlines ![b](2)\nand",
            "Two\nlines\nand\n{a|1}{b|2}\n",
        ),
        ("# Head ![a](1)\ntext", "# Head\n{a|1}\ntext"),
        // Neighbours stand together.
        (
            "![a](1) ![b](2)\n\n![c](3)\n\nEnd",
            "{a|1}{b|2}{c|3}\n\n\nEnd",
        ),
        ("Text ![a](1)\n\n![b](2)", "Text\n{a|1}{b|2}\n\n"),
        // In a list under their own item, and instead of one that is nothing else.
        ("- one ![a](1)\n- two", "- one\n  {a|1}\n- two"),
        ("- ![a](1)\n- ![b](2)\n- c", "{a|1}{b|2}\n- c"),
        (
            "1. one\n   more ![a](1)\n2. two",
            "1. one\n   more\n   {a|1}\n2. two",
        ),
        ("- a\n  - ![x](1)\n- b", "- a\n  {x|1}\n- b"),
        (
            "> said ![a](1)\n> more\n\nEnd",
            "> said\n> more\n> {a|1}\n\nEnd",
        ),
        // A cell keeps the words.
        (
            "| a | b |\n|---|---|\n| ![x y](1) | c |\n\nEnd",
            "| a | b |\n|---|---|\n| x y | c |\n\n{x y|1}\n\nEnd",
        ),
        (
            "| ![h](0) | b |\n|:-:|---|\n| 1 | 2 |",
            "| h | b |\n|:-:|---|\n| 1 | 2 |\n\n{h|0}\n",
        ),
        // As the person who wrote it meant it.
        ("`![x](y)` ``a ` ![x](y)``", "`![x](y)` ``a ` ![x](y)``"),
        ("```\n![x](y)\n```\n![a](1)", "```\n![x](y)\n```\n{a|1}\n"),
        ("~~~md\n```\n![x](y)\n~~~", "~~~md\n```\n![x](y)\n~~~"),
        ("Code:\n\n    ![x](y)", "Code:\n\n    ![x](y)"),
        ("\\![x](y)", "\\![x](y)"),
        // Addresses.
        ("![x](</my (own)/a b.png>)", "{x|/my (own)/a b.png}\n"),
        ("![x](/a b(1).png \"Title\")", "{x|/a b(1).png}\n"),
        (
            "[![x](https://a.com/1.png)](https://b.com)",
            "{x|https://a.com/1.png|https://b.com}\n",
        ),
        ("![a [b] c](1)", "{a [b] c|1}\n"),
        (
            "<img src=\"/a.png\" alt=\"A &quot;b&quot;\" width=3>",
            "{A \"b\"|/a.png}\n",
        ),
        // What isn't one stays as it is written.
        ("![x][ref] ![](", "!\\[x][ref] !\\[]("),
        ("![x]()", "!\\[x]()"),
    ] {
        assert_eq!(apart(text), is, "{text}");
    }
}

#[test]
fn a_mark_is_read_as_it_was_written() {
    let named = |target: &str, words: &str| Named {
        target: target.into(),
        words: words.into(),
        link: Some("https://a.com/-->x".into()),
    };
    let all = [named("https://a.com/--><b>", "--> \u{e9} \"quoted\" \\")];
    let text = format!(
        "[![{}](<{}>)](https://a.com/-->x)",
        all[0].words.replace('\\', "\\\\"),
        all[0].target
    );
    // (`>` ends an address in `<…>`.)
    assert!(set_apart(&text).matches("-->").count() <= 2);
    let text = "[![--> \u{e9} \"q\"](https://a.com/-->)](https://a.com/-->x)";
    let made = set_apart(text);
    assert_eq!(made.matches("-->").count(), 1, "{made}");
    let read = read(&made).unwrap();
    assert_eq!(read[0].words, "--> \u{e9} \"q\"");
    assert_eq!(read[0].target, "https://a.com/-->");
    for other in ["<!-- else -->", "<!--aere-media nonsense-->", "<b>"] {
        assert_eq!(super::text::read(other), None);
    }
}

#[test]
fn there_is_a_most() {
    let text = "![a](1) ".repeat(50);
    let made = set_apart(&text);
    let (left, comment) = made.split_once('\n').unwrap();
    assert_eq!(read(comment).unwrap().len(), 40);
    assert_eq!(left.matches("!\\[a](1)").count(), 10);
    // Many that never close are given up on.
    let open = "![".repeat(200_000);
    let begun = std::time::Instant::now();
    let _ = set_apart(&open);
    assert!(begun.elapsed() < Duration::from_secs(20));
    let long = format!("![{}](1)", "w".repeat(1_000));
    assert_eq!(read(&set_apart(&long)).unwrap()[0].words.len(), 300);
}

#[test]
fn a_copy_leaves_out_what_only_the_chat_has() {
    let text = "A ![dot](data:image/png;base64,AAAA) b\n![c](/d.png) `x`";
    assert_eq!(to_copy(text), "A dot b\n![c](/d.png) `x`");
    assert_eq!(to_copy("![c](/d.png)"), "![c](/d.png)");
}

#[test]
fn names_and_kinds() {
    let named = |target: &str, words: &str| Named {
        target: target.into(),
        words: words.into(),
        link: None,
    };
    for (target, name, kind) in [
        ("/a/b%20c.png", "b c.png", MediaKind::Picture),
        (
            "https://a.com/x/film.MP4?a=b.png",
            "film.MP4",
            MediaKind::Video,
        ),
        ("C:\\my\\song.mp3", "song.mp3", MediaKind::Audio),
        ("https://a.com/", "", MediaKind::Picture),
        ("data:image/png;base64,AAAA", "", MediaKind::Picture),
        ("data:audio/wav;base64,AAAA", "", MediaKind::Audio),
    ] {
        let one = named(target, "");
        assert_eq!((one.name().as_str(), one.kind()), (name, kind), "{target}");
    }
    assert_eq!(named("/a.png", "Words").name(), "Words");
    assert_eq!(named("/a b.png", "W").markdown(), "![W](</a b.png>)");
    assert_eq!(named("data:image/png;base64,AAAA", "W").markdown(), "W");
}

/// The numbers of today's app (`AgentPaneMediaRows`, `AgentPaneMediaTile`).
#[test]
fn sizes() {
    for (own, alone, among, narrow) in [
        ((1040., 400.), (520., 200.), (360., 180.), (338., 130.)),
        ((400., 800.), (200., 400.), (108., 180.), (78., 130.)),
        ((100., 50.), (100., 50.), (100., 50.), (100., 50.)),
        ((3., 2.), (28., 28.), (42., 28.), (42., 28.)),
        ((9000., 90.), (520., 28.), (360., 90.), (360., 90.)),
    ] {
        assert_eq!(size_among(own, true, 700.), alone, "{own:?}");
        assert_eq!(size_among(own, false, 700.), among, "{own:?}");
        assert_eq!(size_among(own, false, 400.), narrow, "{own:?}");
    }
    assert_eq!(size_among((1040., 400.), true, 260.), (260., 100.));
    assert_eq!(line_width(100.2, None), 159.);
    assert_eq!(line_width(900., None), 360.);
    assert_eq!(line_width(100., Some(80.)), 252.);
    assert_eq!(line_width(900., Some(80.)), 360.);
    assert_eq!(line_width(900., Some(400.)), 532.);
}
