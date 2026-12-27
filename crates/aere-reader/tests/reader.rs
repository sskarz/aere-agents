//! The reader as a process, started by these tests as the app starts itself.

use std::io::{Cursor, Write as _};
use std::time::Duration;

use aere_reader::{Limits, Opened, Pdf, Program};
use loft_docs::pdf::{LinkTo, Pin};
use loft_docs::{Cell, DocKind};

/// Longer than anything here takes: only a hung test meets it.
const LONG: Duration = Duration::from_secs(120);

fn program() -> Program {
    let mut program = Program::new(env!("CARGO_BIN_EXE_aere-reader").into());
    program.limits.open = LONG;
    program.limits.page = LONG;
    program.limits.idle = LONG;
    program
}

/// A PDF of empty pages, each with one link, and as many bytes of nothing.
fn pdf(pages: usize, padding: usize) -> Vec<u8> {
    let mut objects = vec!["<< /Type /Catalog /Pages 2 0 R >>".to_owned()];
    let kids: String = (0..pages)
        .map(|page| format!("{} 0 R ", page + 3))
        .collect();
    objects.push(format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>"));
    for _ in 0..pages {
        objects.push(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Annots [ << /Type /Annot /Subtype /Link \
             /Rect [20 50 150 80] /A << /S /URI /URI (https://example.com/a) >> >> ] >>"
                .to_owned(),
        );
    }
    let mut out = format!("%PDF-1.4\n%{}\n", " ".repeat(padding));
    let mut table = String::new();
    for (number, object) in objects.iter().enumerate() {
        table.push_str(&format!("{:010} 00000 n \n", out.len()));
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", number + 1));
    }
    let (start, size) = (out.len(), objects.len() + 1);
    out.push_str(&format!(
        "xref\n0 {size}\n0000000000 65535 f \n{table}trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
    ));
    out.into_bytes()
}

fn open_pdf(program: &Program, bytes: Vec<u8>) -> Pdf {
    match program.open(DocKind::Pdf, "pdf", bytes) {
        Ok(Opened::Pdf(pdf)) => pdf,
        other => panic!("not an open PDF: {other:?}"),
    }
}

/// A Word file with one paragraph that says `text` and one picture.
fn word(text: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    let document = format!(
        r#"<w:document xmlns:w="w" xmlns:a="a" xmlns:r="r"><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p>
        <w:p><w:r><w:drawing><a:blip r:embed="p"/></w:drawing></w:r></w:p></w:body></w:document>"#
    );
    let links = r#"<Relationships><Relationship Id="p" Type="x/image" Target="media/a.png"/></Relationships>"#;
    for (name, bytes) in [
        ("word/document.xml", document.as_bytes()),
        ("word/_rels/document.xml.rels", links.as_bytes()),
        ("word/media/a.png", b"a picture"),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn documents_come_back_as_they_are_read_in_place() {
    let bytes = word("Hello");
    let loft_docs::Document::Word(here) =
        loft_docs::load_bytes(DocKind::Word, "docx", &bytes).unwrap()
    else {
        panic!("not a Word document");
    };
    let Opened::Word(there) = program().open(DocKind::Word, "docx", bytes).unwrap() else {
        panic!("not a Word document");
    };
    assert_eq!(there, here);
    assert!(there.markdown.contains("Hello"));
    assert_eq!(there.images[0].bytes, b"a picture");

    let table = b"a,1.5,true\nb,,x".to_vec();
    let Opened::Spreadsheet(book) = program().open(DocKind::Spreadsheet, "csv", table).unwrap()
    else {
        panic!("not a spreadsheet");
    };
    assert_eq!(
        book.sheets[0].rows[0],
        [Cell::Text("a".into()), Cell::Number(1.5), Cell::Bool(true)]
    );
}

#[test]
fn a_pdf_answers_page_by_page() {
    let pdf = open_pdf(&program(), pdf(2, 0));
    assert_eq!(pdf.pages, [(200., 100.); 2]);
    assert!(!pdf.truncated);
    let page = pdf.render(1, 2.).unwrap();
    assert_eq!(
        (page.width, page.height, page.rgba.len()),
        (400, 200, 320_000)
    );
    let text = pdf.page_text(0).unwrap();
    assert_eq!(
        text.links[0].to,
        LinkTo::Url("https://example.com/a".into())
    );
    let pin = Pin {
        x: 0.5,
        y: 0.5,
        n: 1,
        area: None,
    };
    assert!(
        pdf.render_marked_png(0, 100, &[pin])
            .unwrap()
            .starts_with(b"\x89PNG")
    );
    // What can't be is said, and the next question is answered all the same.
    assert!(pdf.render(2, 1.).is_err());
    assert!(pdf.render(0, 1.).is_ok());
}

#[test]
fn what_is_wrong_with_a_file_is_said() {
    for kind in [
        DocKind::Word,
        DocKind::Spreadsheet,
        DocKind::Slides,
        DocKind::Pdf,
    ] {
        let there = program()
            .open(kind, "xls", b"nothing".to_vec())
            .unwrap_err();
        let here = loft_docs::load_bytes(kind, "xls", b"nothing").unwrap_err();
        assert_eq!(format!("{there:#}"), format!("{here:#}"));
    }
}

#[test]
fn a_reader_that_needs_too_much_memory_is_the_only_one_to_end() {
    let text = "a".repeat(4_000_000);
    let mut program = program();
    assert!(program.open(DocKind::Word, "docx", word(&text)).is_ok());
    program.limits.memory = 2_000_000;
    let err = program
        .open(DocKind::Word, "docx", word(&text))
        .unwrap_err();
    assert_eq!(err.to_string(), "this needs too much memory to show");
    assert!(program.open(DocKind::Word, "docx", word("Hello")).is_ok());
}

#[test]
fn a_page_that_needs_too_much_memory_leaves_the_others() {
    let mut program = program();
    program.limits.memory = 30_000_000;
    let pdf = open_pdf(&program, pdf(2, 0));
    // 8000 by 4000 pixels take 128 MB.
    let err = pdf.render(0, 40.).unwrap_err();
    assert_eq!(err.to_string(), "this needs too much memory to show");
    assert!(pdf.render(1, 1.).is_ok());
}

#[test]
fn a_reader_that_takes_too_long_is_ended() {
    let mut program = program();
    program.limits.open = Duration::ZERO;
    let err = program
        .open(DocKind::Word, "docx", word("Hello"))
        .unwrap_err();
    assert_eq!(err.to_string(), "this takes too long to show");
}

#[test]
fn a_reader_that_ended_by_itself_is_started_again() {
    let mut program = program();
    program.limits.idle = Duration::ZERO;
    let pdf = open_pdf(&program, pdf(1, 0));
    for _ in 0..5 {
        assert!(pdf.page_text(0).is_ok());
    }
}

#[test]
fn a_large_file_goes_through() {
    let pdf = open_pdf(&program(), pdf(1, 5_000_000));
    assert_eq!(pdf.pages.len(), 1);
}

#[test]
fn another_program_is_not_taken_for_a_reader() {
    // Without the argument it ends at once and says nothing.
    let program = Program::new(std::env::current_exe().unwrap());
    let mut program = program;
    program.limits = Limits {
        open: LONG,
        ..Limits::default()
    };
    assert!(program.open(DocKind::Word, "docx", word("Hello")).is_err());
}
