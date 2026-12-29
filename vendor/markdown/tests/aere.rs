// Added for Aere Agents: see AERE.md.
use markdown::{mdast::Node, to_html, to_mdast, Constructs, ParseOptions};

/// Those of gpui-kit's text views.
fn options() -> ParseOptions {
    ParseOptions {
        constructs: Constructs {
            math_text: true,
            math_flow: true,
            ..Constructs::gfm()
        },
        ..ParseOptions::gfm()
    }
}

fn blocks(text: &str) -> Vec<Node> {
    match to_mdast(text, &options()) {
        Ok(Node::Root(root)) => root.children,
        other => panic!("{:?}", other),
    }
}

#[test]
fn an_item_ends_where_the_next_begins() {
    for (text, lists, items) in [
        ("2) ```\n- ", 2, 1),
        ("- ```\n1. a", 2, 1),
        ("- $$\n1. ", 2, 1),
        ("- ```\n- a", 1, 2),
        ("- ```\n- ```\n- a", 1, 3),
        ("- a\n- b", 1, 2),
        ("- - ```\n- a", 1, 2),
    ] {
        let blocks = blocks(text);
        assert_eq!(blocks.len(), lists, "{:?}", text);
        for list in &blocks {
            let Node::List(list) = list else {
                panic!("{:?}: {:?}", text, list)
            };
            assert_eq!(list.children.len(), items, "{:?}", text);
        }
    }
    assert_eq!(
        to_html("- ```\n1. a"),
        "<ul>\n<li>\n<pre><code>\n</code></pre>\n</li>\n</ul>\n<ol>\n<li>a</li>\n</ol>"
    );
}

#[test]
fn an_underline_that_is_none_goes_into_the_heading_after_it() {
    for text in ["a\n- \n===\nb\n===", "`\n- \n===\nhello\n===\n"] {
        let blocks = blocks(text);
        assert_eq!(blocks.len(), 2, "{:?}", text);
        assert!(blocks.iter().all(|it| matches!(it, Node::Heading(_))));
    }
    assert_eq!(
        to_html("a\n- \n===\nb\n==="),
        "<h2>a</h2>\n<h1>===\nb</h1>"
    );
}

#[test]
fn made_up_texts_never_panic() {
    #[rustfmt::skip]
    let parts = [
        "`", "```", "```rs", "\n", "\n", "\n", "\n\n", "- ", "-", "* ", "1. ", "2) ", "> ", "===",
        "---", "***", "# ", "#", "*", "**", "_", "~~", "~~~", "[", "]", "(", ")", "![", "[^a]",
        "[^a]: ", "[a]: b", "[a]", "<a>", "<!--", "-->", "<div>", "<a@b.c>", "https://a.b", "|",
        "|-|-|", "| a | b |", "$", "$$", "\\", "&amp;", " ", "    ", "\t", "hello", "é", "🙂",
        "\r\n", "\"", "[ ] ", "[x] ",
    ];
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below as u64) as usize
    };
    let options = options();
    for _ in 0..30_000 {
        let many = 2 + next(18);
        let text: String = (0..many).map(|_| parts[next(parts.len())]).collect();
        // The panic says where; the text is told apart by this.
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            to_mdast(&text, &options).is_ok()
        }));
        assert_eq!(done.ok(), Some(true), "{:?}", text);
    }
}
