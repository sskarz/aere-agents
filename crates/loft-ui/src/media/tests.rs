// Changed for Aere Agents: new here.
use super::text::{Growing, is_too_much, lines, read};
use super::*;

/// The Markdown with its comments as `{words|address}`.
fn apart(text: &str) -> String {
    let text = set_apart(text).into_owned();
    let lines = text.split('\n').map(|line| {
        let Some(at) = line.find("<!--") else {
            return line.to_owned();
        };
        let (_, all) = read(&line[at..]).unwrap();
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
        // What is left stays what it was.
        ("![a](1) - by month", "\\- by month\n{a|1}\n"),
        ("![a](1) 1. x", "1\\. x\n{a|1}\n"),
        ("![a](1) # x", "\\# x\n{a|1}\n"),
        ("![a](1) *so*", "*so*\n{a|1}\n"),
        ("*![a](1) so*", "*so*\n{a|1}\n"),
        ("**![a](1)**", "{a|1}\n"),
        ("# ![a](1)\nText", "{a|1}\nText"),
        ("10. ![a](1)\n    Then", "10. {a|1}\n    Then"),
        ("-   ![a](1)\n\n    So it is.", "-   {a|1}\n\n    So it is."),
        ("- a\n\n      ![x](y)", "- a\n\n      ![x](y)"),
        (
            "> ```\n> code\nText ![a](1)",
            "> ```\n> code\nText\n{a|1}\n",
        ),
        // Nothing in a block of HTML is Markdown, and one swallows what stands right under it.
        ("<p>![a](1)</p>\n\n![b](2)", "<p>![a](1)</p>\n\n{b|2}\n"),
        // Only what the text views take for words is read.
        ("Look:\n    ![a](1)", "Look:\n{a|1}\n"),
        ("- item\n      ![a](1)", "- item\n  {a|1}\n"),
        ("Code:\n\n\t![a](1)", "Code:\n\n\t![a](1)"),
        (
            "```\n> ```\n![a](1)\n```\n![b](2)",
            "```\n> ```\n![a](1)\n```\n{b|2}\n",
        ),
        ("```\n- ```\n![a](1)\n```", "```\n- ```\n![a](1)\n```"),
        ("- <div>x</div>\n- ![a](1)", "- <div>x</div>\n{a|1}\n"),
        ("> <p>y</p>\n\n![a](1)", "> <p>y</p>\n\n{a|1}\n"),
        ("- ```\n  x\n- ![a](1)", "- ```\n  x\n{a|1}\n"),
        ("- [ ] do ![a](1)\n- b", "- [ ] do\n  {a|1}\n- b"),
        ("-\t![a](1) x\n- b", "-\tx\n    {a|1}\n- b"),
        ("- - ![a](1)", "- {a|1}\n"),
        ("> ![a](1)\n>\n> ![b](2)", "> {a|1}{b|2}\n>\n"),
        ("> ![a](1)\n\n![b](2)", "> {a|1}\n\n{b|2}\n"),
        ("Head ![a](1)\n===\nText", "Head\n===\n{a|1}\nText"),
        ("![a](1)\n2. x", "{a|1}\n2\\. x"),
        // Marks round words and pictures stay round the words.
        ("**Before: ![a](1)**", "**Before:**\n{a|1}\n"),
        ("So **![a](1) it** is", "So **it** is\n{a|1}\n"),
        ("A ![a](1) *b*", "A *b*\n{a|1}\n"),
        ("![a](1) <me@example.com>", "<me@example.com>\n\n{a|1}\n"),
        ("Code `a\n![x](y)` ![b](2)", "Code `a\n![x](y)`\n{b|2}\n"),
        ("Code `a\nb` ![b](2) `c`", "Code `a\nb` `c`\n{b|2}\n"),
        (
            "> Code `a\n> ![x](y)` ![b](2)",
            "> Code `a\n> ![x](y)`\n> {b|2}\n",
        ),
        // No words are lost with an address that isn't one.
        (
            "![x](<a.png> is broken, see (this) ok",
            "!\\[x](<a.png> is broken, see (this) ok",
        ),
        ("![x](<a b.png> \"T\") ok", "ok\n{x|a b.png}\n"),
        ("<br>![a](1)", "{a|1}\n"),
        ("![a](1)<br>\n<br>\n![b](2)", "{a|1}{b|2}\n"),
        ("![a](1) <https://b.com>", "<https://b.com>\n\n{a|1}\n"),
        (
            "<p align=\"center\">\n  <img src=\"1\">\n  <img src=\"2\" alt=\"b\">\n</p>\n\nEnd",
            "{|1}{b|2}\n\nEnd",
        ),
        (
            "<pre>\n\n![a](1)\n</pre>\n![b](2)",
            "<pre>\n\n![a](1)\n</pre>\n{b|2}\n",
        ),
        // What isn't one stays as it is written.
        ("![x][ref] ![](", "!\\[x][ref] !\\[]("),
        ("![x]()", "!\\[x]()"),
    ] {
        assert_eq!(apart(text), is, "{text}");
    }
}

/// Whatever stands round a picture: its mark is a block of its own for the text views, none is left in the words, and no word is lost.
#[test]
fn a_mark_is_always_a_block() {
    use markdown::mdast::Node;
    fn look(node: &Node, marks: &mut usize) {
        match node {
            Node::Html(html) => *marks += read(&html.value).map_or(0, |(_, all)| all.len()),
            Node::Image(_) => *marks += 1_000,
            _ => node
                .children()
                .iter()
                .for_each(|all| all.iter().for_each(|one| look(one, marks))),
        }
    }
    const PARTS: [&str; 18] = [
        "![a](1)",
        "![b](2)",
        " ![c](3) ",
        "hello",
        " ",
        "\n",
        "\n",
        "\n\n",
        "\n  ",
        "> ",
        "- ",
        "1. ",
        "10. ",
        "# ",
        "**",
        "*",
        "\n```\n",
        "\\",
    ];
    let mut seed = 7_u64;
    for _ in 0..20_000 {
        let mut text = String::new();
        for _ in 0..12 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            text.push_str(PARTS[(seed >> 33) as usize % PARTS.len()]);
        }
        let made = set_apart(&text);
        let written: usize = made
            .lines()
            .filter_map(|line| read(&line[line.find("<!--")?..]))
            .map(|(_, all)| all.len())
            .sum();
        let mut marks = 0;
        look(
            &markdown::to_mdast(&made, &markdown::ParseOptions::gfm()).unwrap(),
            &mut marks,
        );
        assert_eq!(marks, written, "{text:?} {made:?}");
        assert_eq!(
            made.matches("hello").count(),
            text.matches("hello").count(),
            "{text:?} {made:?}"
        );
    }
}

#[test]
fn a_mark_is_read_as_it_was_written() {
    let text = "[![--> \u{e9} \"q\"](https://a.com/-->)](https://a.com/-->x)";
    let made = set_apart(text);
    assert_eq!(made.matches("-->").count(), 1, "{made}");
    let (_, read) = read(&made).unwrap();
    assert_eq!(read[0].words, "--> \u{e9} \"q\"");
    assert_eq!(read[0].target, "https://a.com/-->");
    for other in ["<!-- else -->", "<!--aere-media nonsense-->", "<b>"] {
        assert_eq!(super::text::read(other), None);
    }
}

#[test]
fn an_answer_cant_leave_a_mark_itself() {
    let real = set_apart("![w](/x)").into_owned();
    // As the app writes it, but for the number that only this start of the app knows.
    let (at, end) = (real.find("media-").unwrap() + 6, real.find(" [").unwrap());
    let forged = format!("{}{}{}", &real[..at], "0".repeat(end - at), &real[end..]);
    let forged = forged.trim_end();
    assert!(read(&real).is_some() && read(forged).is_none());
    for text in [forged.to_owned(), format!("{forged}\n\n![a](1)")] {
        let made = set_apart(&text);
        let marks = made.lines().filter_map(read);
        let named: Vec<_> = marks.flat_map(|(_, all)| all).collect();
        assert!(named.iter().all(|one| &*one.target == "1"), "{made}");
    }
}

/// While more is written each keeps its number.
#[test]
fn each_has_its_number() {
    let text = "![a](1) ![b](2)\n\nText\n\n![c](3)";
    let made = set_apart(text);
    let numbers: Vec<_> = made
        .lines()
        .filter_map(read)
        .map(|(n, all)| (n, all.len()))
        .collect();
    assert_eq!(numbers, [(0, 2), (2, 1)]);
}

#[test]
fn there_is_a_most() {
    let text = "![a](1) ".repeat(50);
    let made = set_apart(&text);
    let (left, comment) = made.split_once('\n').unwrap();
    assert_eq!(read(comment).unwrap().1.len(), 40);
    assert_eq!(left.matches("!\\[a](1)").count(), 10);
    let long = format!("![{}](1)", "w".repeat(1_000));
    assert_eq!(read(&set_apart(&long)).unwrap().1[0].words.len(), 300);
}

/// Text made to hold the window: just under what is still read, and over it.
#[test]
fn hostile_text_is_read_soon_or_left_as_it_is() {
    let took = |text: &str| {
        let begun = std::time::Instant::now();
        set_apart(text);
        begun.elapsed()
    };
    // Measured by an answer that somebody could write, so that a slow computer counts for both.
    let usual =
        "Some **words**, `code` and [a link](https://a.com).\n\n- one\n- two\n\n".repeat(700);
    let usual = format!("![a](1)\n\n{usual}");
    let usual = (0..3).map(|_| took(&usual)).max().unwrap();
    for (start, part, under) in [
        ("", "![", 1_900),
        ("", "[", 1_900),
        ("", "[a](", 1_900),
        ("", "*a*", 2_900),
        ("", "a~ ", 950),
        ("", "a~~~", 950),
        ("", "``\\", 950),
        ("", "$$\\", 950),
        ("", "_www.a_", 450),
        ("", "<!-- ", 180),
        ("", "<? ", 180),
        ("", "a\n", 5_500),
        ("", "\n", 5_500),
        ("", "a\r", 5_500),
        ("", "a\n\n", 2_700),
        ("", "> ", 31),
        ("", "- ", 31),
        ("", "1. ", 31),
        // Few lines of many cells, and many of few.
        ("|a|a|\n|-|-|\n", "|a", 5_500),
        ("|a|a|\n|-|-|\n", "|a|a|\n", 1_700),
        ("", "|a|\n|-|\n|a|\n\n", 750),
    ] {
        let text = |many: usize| format!("![a](1)\n\n{start}{}![b](2)", part.repeat(many));
        assert!(!is_too_much(&text(under)), "{part:?}");
        let over = text(under * 3 / 2);
        assert!(is_too_much(&over), "{part:?}");
        assert_eq!(set_apart(&over), over.replace("![", "!\\["), "{part:?}");
        // (It is about as long. Without a limit it would be hundreds of times.)
        let is_soon = (0..5).any(|_| took(&text(under)) < usual * 20);
        assert!(is_soon, "{part:?}");
    }
}

/// Code takes the parser no time, however long it is and whatever is in it, and it is copied as it stands there.
#[test]
fn code_takes_no_answer_its_pictures() {
    let code = "    let snake_case_name = vec![a_b[0], *c_d]; // ~ | ![x](y)\n".repeat(7_000);
    for (before, after) in [
        ("```rust\n", "```\n"),
        ("~~~~\n```\n", "~~~~\n"),
        ("1. a\n   ```\n", "   ```\n"),
    ] {
        let text = |more: &str| format!("![a](1)\n\n{before}{code}{after}{more}\n![b](2)\n");
        let made = set_apart(&text("")).into_owned();
        assert!(made.contains(&code), "{before:?}");
        assert_eq!(made.lines().filter_map(read).count(), 2, "{before:?}");
        // Nor is a backslash written into it where the rest is too much.
        let made = set_apart(&text(&"[".repeat(3_000))).into_owned();
        assert!(made.contains(&code) && made.starts_with("!\\[a](1)"));
        assert!(made.ends_with("!\\[b](2)\n"));
    }
    // What only looks like code, or ends sooner, is counted.
    let slow = "[".repeat(3_000);
    for not in [
        format!("a\n    ```\n{slow}"),
        format!("<!-- a\n```\n-->\n{slow}"),
        format!("<div>\n```\n\n{slow}"),
        format!("- a\n  ```\n{slow}"),
        format!("- ```\n  ```\n{slow}"),
        format!("$$\n```\n$$\n{slow}"),
        format!("```\na\n```\n{slow}"),
        format!("``` `a`\n{slow}"),
        format!("~~~\r~~~\n{slow}"),
        format!("<div>\n\u{a0}\n```\n\n{slow}"),
        format!("```\n```\u{a0}\n```\n{slow}"),
        format!("\u{feff}```\n```\n{slow}"),
        format!("a\n<x>\n```\n\n~~~\n```\n{slow}"),
        // A line that only looks empty.
        format!("{}\n\u{a0}\n", "[".repeat(29)).repeat(1_500),
        format!("{}\n\u{c}\n", "[".repeat(29)).repeat(1_500),
    ] {
        assert!(
            is_too_much(&not),
            "{:?}",
            not.chars().take(20).collect::<String>()
        );
    }
    assert!(!is_too_much(&format!("```\n{slow}")));
}

/// No line is taken for code that the parser reads as words: it would not be counted.
#[test]
fn what_counts_as_code_is_code_for_the_parser() {
    use markdown::mdast::Node;
    fn codes(node: &Node, all: &mut Vec<std::ops::Range<usize>>) {
        if let (Node::Code(_), Some(at)) = (node, node.position()) {
            all.push(at.start.offset..at.end.offset);
        }
        let children = node.children().into_iter().flatten();
        children.for_each(|child| codes(child, all));
    }
    const PARTS: [&str; 42] = [
        "```\n",
        "```\n",
        "~~~\n",
        "````\n",
        "  ```\n",
        "   ```\n",
        "    ```\n",
        "```rust\n",
        "```",
        "~~~",
        "- ```\n",
        "> ```\n",
        "> a\n",
        "- a\n",
        "  a\n",
        "1. b\n",
        "    c\n",
        "  - x\n",
        "a\n",
        "\n",
        "\n",
        "<div>\n",
        "\t<div>\n",
        "<x>\n",
        "> <x>\n",
        "<pre>\n",
        "<!-- \n",
        "-->\n",
        "$$\n",
        "| a |\n",
        "|---|\n",
        "[a]: b\n",
        "[^a]: x\n",
        "\r",
        "\r\n",
        "\u{a0}",
        "\u{a0}\n",
        "\u{feff}",
        "\t",
        "\u{c}\n",
        "\0",
        "\u{b}",
    ];
    let mut seed = 5_u64;
    let mut next = |most: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % most
    };
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    let mut found = 0;
    for n in 0..30_000 {
        let start = if n % 9 == 0 { "\u{feff}" } else { "" };
        let parts: String = (0..7).map(|_| PARTS[next(PARTS.len())]).collect();
        let text = format!("{start}{parts}");
        let mut all = Vec::new();
        codes(&markdown::to_mdast(&text, &options).unwrap(), &mut all);
        let mut at = 0;
        for (line, is_code) in lines(&text) {
            let begins = at + line.len() - line.trim_start().len();
            let ends = at + line.trim_end().len();
            at += line.len();
            if is_code && ends > begins {
                let is_real = |code: &std::ops::Range<_>| code.start <= begins && ends <= code.end;
                assert!(all.iter().any(is_real), "{text:?} {line:?}");
                found += 1;
            }
        }
    }
    assert!(found > 10_000, "{found}");
}

/// An answer comes word by word: what is shown goes on where it was, only its last block is read again, and at the end it is what it is when
/// read whole.
#[test]
fn an_answer_that_is_written_goes_on() {
    let text = "Two pictures: ![a](1) and **![b](2) this**.\n\n![c](3)\n\n- one ![d](4)\n- ![e](5)\n- three\n\n> said ![f](6)\n\n\
        | a | b |\n|---|---|\n| ![g](7) | c |\n\n```\n![x](y)\n```\nEnd `![x\n](y)` ![h](8)\n\n";
    let (mut growing, mut shown, mut replaced) = (Growing::default(), String::new(), 0);
    for (at, c) in text.char_indices() {
        let arrived = crate::items::arrived(&text[..at + c.len_utf8()]);
        let now = growing.grows(arrived).unwrap().into_owned();
        replaced += usize::from(!now.starts_with(&shown));
        shown = now;
    }
    assert_eq!(shown, set_apart(text));
    // (All of it anew only where a picture's text begins and ends.)
    assert!(replaced <= 8 * 2, "{replaced}");
    // What is settled isn't read again.
    assert!(growing.last(text) < 30, "{}", growing.last(text));
    // Another text begins anew.
    assert_eq!(
        growing.grows("![a](1)\n\n").unwrap(),
        set_apart("![a](1)\n\n")
    );

    // After the last picture it comes as it is written, however long it gets, code with `![` in it too.
    for tail in [
        "A line of words.\n\n",
        "A line of `vec![1]` in a block\nof two.\n\n",
        "    vec![1];\n",
    ] {
        let start = match tail.starts_with(' ') {
            true => "![a](1)\n\n```\n",
            false => "![a](1)\n\n",
        };
        let text = format!("{start}{}", tail.repeat(40_000 / tail.len()));
        let (mut growing, mut shown) = (Growing::default(), String::new());
        for end in (start.len()..text.len()).step_by(97) {
            let now = growing.grows(&text[..end]).expect(tail).into_owned();
            // (Code that hasn't ended yet is no code.)
            assert!(now.starts_with(&shown) || tail.contains('`'), "{tail:?}");
            shown = now;
        }
        assert!(shown.len() > 39_000);
    }

    // One block that is long is read again now and then.
    let list = "- one ![a](1)\n".repeat(3_000);
    let mut growing = Growing::default();
    let ends = (140..list.len()).step_by(140);
    let read = ends.filter(|end| growing.grows(&list[..*end]).is_some());
    assert!(read.count() < 160);
    // Not so if it is another text, though it is about as long.
    let mut growing = Growing::default();
    assert!(growing.grows(&list).is_some());
    assert!(growing.grows(&format!("{list}- ")).is_none());
    let other = list.replace("one", "two") + "- ";
    assert_eq!(
        growing.grows(&other).unwrap().matches("- two").count(),
        3_000
    );
}

/// Whatever comes, and in whatever pieces: at its end it is what it is when read whole.
#[test]
fn random_answers_are_the_same_in_the_end() {
    const BLOCKS: [&str; 24] = [
        "- one ![a](1)",
        "- ![b](2)",
        "Text ![b](2) here",
        "And **bold ![g](7)** `code` ![",
        "```\nlet x = vec![1];\n\n![a](1)\n```",
        "   ```\n   ![a](1)\n   ```",
        "~~~",
        "> said ![c](3)\n> and more",
        "# Head ![d](4)",
        "Head ![d](4)\n===",
        "| a | b |\n|---|---|\n| ![e](5) | c |",
        "  more of it",
        "1. x ![f](6)\n2. y",
        "`vec![1]\n![x](y)` and so",
        "---",
        "<img src=\"/a.png\">",
        "<p>\n<img src=\"/a.png\">\n</p>",
        "<!-- ![a](1)",
        "![h](8)",
        "![h](8) ![i](9)",
        "[![i](9)](https://a.com)",
        "- [ ] do ![j](10)",
        "   - in ![k](11)",
        "$$\n![a](1)\n$$",
    ];
    let mut seed = 11_u64;
    let mut next = |most: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % most
    };
    for _ in 0..3_000 {
        let blocks: Vec<_> = (0..7).map(|_| BLOCKS[next(BLOCKS.len())]).collect();
        let text = blocks.join("\n\n");
        let (mut growing, mut end) = (Growing::default(), 0);
        while end < text.len() {
            end = (end + 1 + next(16)).min(text.len());
            growing.grows(&text[..end]);
        }
        assert_eq!(growing.read(&text), set_apart(&text), "{text:?}");
    }
}

#[test]
fn a_copy_leaves_out_what_only_the_chat_has() {
    let text = "A ![dot](data:image/png;base64,AAAA) b\n![c](/d.png) `x`";
    assert_eq!(to_copy(text), "A dot b\n![c](/d.png) `x`");
    assert_eq!(to_copy("![c](/d.png)"), "![c](/d.png)");
    assert_eq!(to_copy("![c](<data:image/png;base64,AAAA>)"), "c");
    // Code is what somebody wants to have.
    for code in [
        "`![a](data:image/png;base64,AA)`",
        "```\n![a](data:image/png;base64,AA)\n```",
        "\\![a](data:image/png;base64,AA)",
    ] {
        assert_eq!(to_copy(code), code);
    }
    let begun = std::time::Instant::now();
    let _ = to_copy(&("![".repeat(200_000) + "](data:"));
    assert!(begun.elapsed() < Duration::from_secs(20));
}

#[test]
fn addresses_in_a_message() {
    let of = |words: &str| addresses(words).collect::<Vec<_>>();
    assert_eq!(
        of("See (https://a.com/1.png), `https://b.com/x?y=1`. Not c.com"),
        ["https://a.com/1.png", "https://b.com/x?y=1"]
    );
}

#[test]
fn names_and_kinds() {
    let named = |target: &str, words: &str| Named::new(target.into(), words.into(), None);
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
