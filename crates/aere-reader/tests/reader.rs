//! The reader as a process, started by these tests as the app starts itself.

use std::io::{Cursor, Write as _};
use std::time::Duration;

use aere_reader::{Opened, Pdf, Program};
use futures::FutureExt as _;
use futures::executor::block_on;
use loft_docs::pdf::{LinkTo, Pin};
use loft_docs::{Cell, DocKind};

/// Longer than anything here takes: only a hung test meets it.
const LONG: Duration = Duration::from_secs(120);

fn program() -> Program {
    let mut program = Program::new(env!("CARGO_BIN_EXE_aere-reader").into());
    program.limits.open = LONG;
    program.limits.page = LONG;
    program.limits.svg = LONG;
    program.limits.idle = LONG;
    program
}

/// A PDF of these objects. The first is its catalog.
fn pdf_of(objects: &[String], padding: usize) -> Vec<u8> {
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
    pdf_of(&objects, padding)
}

/// A PDF of one page that nobody lives to see drawn: each of its forms draws the next one twenty times.
fn endless_pdf() -> Vec<u8> {
    const FORMS: usize = 14;
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R /Resources << /XObject << /F 5 0 R >> >> >>"
            .to_owned(),
        "<< /Length 5 >>\nstream\n/F Do\nendstream".to_owned(),
    ];
    for form in 0..FORMS {
        let draws = "/F Do ".repeat(20);
        let (next, length) = (form + 6, draws.len());
        objects.push(format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 200 100] /Resources << /XObject << /F {next} 0 R >> >> /Length {length} >>\n\
             stream\n{draws}\nendstream"
        ));
    }
    objects.push(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 200 100] /Length 0 >>\nstream\n\nendstream"
            .to_owned(),
    );
    pdf_of(&objects, 0)
}

fn svg(size: u32, inside: &str) -> Vec<u8> {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}">{inside}</svg>"#
    )
    .into_bytes()
}

/// An SVG that is never done.
fn endless_svg() -> Vec<u8> {
    svg(
        16,
        r##"<filter id="f"><feTurbulence baseFrequency="0.5" numOctaves="2000000000"/></filter>
        <rect width="16" height="16" filter="url(#f)"/>"##,
    )
}

fn open_pdf(program: &Program, bytes: Vec<u8>) -> Pdf {
    match block_on(program.open(DocKind::Pdf, "pdf", bytes)) {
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
    let Opened::Word(there) = block_on(program().open(DocKind::Word, "docx", bytes)).unwrap()
    else {
        panic!("not a Word document");
    };
    assert_eq!(there, here);
    assert!(there.markdown.contains("Hello"));
    assert_eq!(there.images[0].bytes, b"a picture");

    let table = b"a,1.5,true\nb,,x".to_vec();
    let Opened::Spreadsheet(book) =
        block_on(program().open(DocKind::Spreadsheet, "csv", table)).unwrap()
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
    let page = block_on(pdf.render(1, 2.)).unwrap();
    assert_eq!(
        (page.width, page.height, page.rgba.len()),
        (400, 200, 320_000)
    );
    let text = block_on(pdf.page_text(0)).unwrap();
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
        block_on(pdf.render_marked_png(0, 100, &[pin]))
            .unwrap()
            .starts_with(b"\x89PNG")
    );
    // What can't be is said, and the next question is answered all the same.
    assert!(block_on(pdf.render(2, 1.)).is_err());
    assert!(block_on(pdf.render(0, 1.)).is_ok());
}

#[test]
fn what_is_wrong_with_a_file_is_said() {
    for kind in [
        DocKind::Word,
        DocKind::Spreadsheet,
        DocKind::Slides,
        DocKind::Pdf,
    ] {
        let there = block_on(program().open(kind, "xls", b"nothing".to_vec())).unwrap_err();
        let here = loft_docs::load_bytes(kind, "xls", b"nothing").unwrap_err();
        assert_eq!(format!("{there:#}"), format!("{here:#}"));
    }
}

#[test]
fn a_reader_that_needs_too_much_memory_is_the_only_one_to_end() {
    let text = "a".repeat(4_000_000);
    let mut program = program();
    assert!(block_on(program.open(DocKind::Word, "docx", word(&text))).is_ok());
    program.limits.memory = 2_000_000;
    let err = block_on(program.open(DocKind::Word, "docx", word(&text))).unwrap_err();
    assert_eq!(err.to_string(), "this needs too much memory to show");
    assert!(block_on(program.open(DocKind::Word, "docx", word("Hello"))).is_ok());
}

#[test]
fn a_page_that_needs_too_much_memory_leaves_the_others() {
    let mut program = program();
    program.limits.memory = 30_000_000;
    let pdf = open_pdf(&program, pdf(2, 0));
    // 8000 by 4000 pixels take 128 MB.
    let err = block_on(pdf.render(0, 40.)).unwrap_err();
    assert_eq!(err.to_string(), "this needs too much memory to show");
    assert!(block_on(pdf.render(1, 1.)).is_ok());
}

#[test]
fn what_takes_too_long_is_ended() {
    let mut program = program();
    let late = "this takes too long to show";
    program.limits.svg = Duration::from_millis(50);
    let svgs = program.svgs().unwrap();
    let err = block_on(svgs.draw(endless_svg())).unwrap_err();
    assert_eq!(err.to_string(), late);

    program.limits.page = Duration::from_millis(50);
    let pdf = open_pdf(&program, endless_pdf());
    let err = block_on(pdf.page_text(0)).unwrap_err();
    assert_eq!(err.to_string(), late);
    // Whoever doesn't wait for it doesn't wait for its end either.
    program.limits.page = LONG;
    let pdf = open_pdf(&program, endless_pdf());
    let waiting = pdf.page_text(0);
    assert!(waiting.now_or_never().is_none());
}

#[test]
fn an_svg_that_brings_its_reader_down_is_the_only_one_not_drawn() {
    let svgs = program().svgs().unwrap();
    let square = |size| svg(size, r#"<rect width="9" height="9" fill="red"/>"#);
    let drawing = block_on(svgs.draw(square(9))).unwrap();
    assert_eq!(
        (drawing.width, drawing.height, drawing.sharpness),
        (18, 18, 2)
    );
    assert_eq!(drawing.rgba, [255, 0, 0, 255].repeat(18 * 18));

    // These two need each other to be drawn.
    let circle = svg(
        16,
        r##"<pattern id="p" width="8" height="8"><rect width="8" height="8" mask="url(#m)"/></pattern>
        <mask id="m"><rect width="8" height="8" fill="url(#p)"/></mask><rect width="16" height="16" fill="url(#p)"/>"##,
    );
    assert!(block_on(svgs.draw(circle)).is_err());
    assert!(block_on(svgs.draw(b"nothing".to_vec())).is_err());
    assert!(block_on(svgs.draw(vec![b' '; 17 * 1024 * 1024])).is_err());
    assert!(block_on(svgs.draw(square(20))).is_ok());
}

#[test]
fn a_reader_that_ended_by_itself_is_started_again() {
    let mut program = program();
    program.limits.idle = Duration::ZERO;
    let pdf = open_pdf(&program, pdf(1, 0));
    for _ in 0..5 {
        assert!(block_on(pdf.page_text(0)).is_ok());
    }
}

#[test]
fn memory_is_there_again_for_the_next_page() {
    let mut program = program();
    program.limits.memory = 30_000_000;
    let pdf = open_pdf(&program, pdf(1, 0));
    // Two megabytes each.
    for _ in 0..40 {
        assert!(block_on(pdf.render(0, 5.)).is_ok());
    }
}

#[test]
fn a_large_file_goes_through() {
    let pdf = open_pdf(&program(), pdf(1, 5_000_000));
    assert_eq!(pdf.pages.len(), 1);
}

#[test]
fn a_very_long_document_is_cut() {
    let text = "a".repeat(9_000_000);
    let Opened::Word(word) = block_on(program().open(DocKind::Word, "docx", word(&text))).unwrap()
    else {
        panic!("not a Word document");
    };
    assert!((8_000_000..8_500_000).contains(&word.markdown.len()));
}

#[test]
fn another_program_is_not_taken_for_a_reader() {
    // Says that it runs no test of that name.
    let mut program = Program::new(std::env::current_exe().unwrap());
    program.limits.open = LONG;
    let err = block_on(program.open(DocKind::Word, "docx", word("Hello"))).unwrap_err();
    assert_eq!(err.to_string(), "another program answered");
}

#[test]
fn a_program_that_was_updated_is_not_started() {
    let path = std::env::temp_dir().join(format!("aere-reader-{}", std::process::id()));
    std::fs::write(&path, "old").unwrap();
    let program = Program::new(path.clone());
    std::fs::write(&path, "newer").unwrap();
    let err = block_on(program.open(DocKind::Word, "docx", word("Hello"))).unwrap_err();
    assert!(err.to_string().contains("it was updated"), "{err}");
    std::fs::remove_file(&path).unwrap();
}

/// Only Linux tells which processes a process started.
#[cfg(target_os = "linux")]
mod as_an_app {
    use super::*;
    use std::io::Read as _;
    use std::process::{Child, Command, Stdio};

    /// Ends with its test.
    struct App(Child);

    impl Drop for App {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// An app that draws this SVG, says a word when it is done and stays.
    fn app(how: &str, svg: Vec<u8>) -> App {
        let mut app = Command::new(env!("CARGO_BIN_EXE_aere-reader"))
            .arg(how)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        app.stdin.take().unwrap().write_all(&svg).unwrap();
        App(app)
    }

    impl App {
        fn wait_until_drawn(&mut self) {
            let mut said = [0; 5];
            let from = self.0.stdout.as_mut().unwrap();
            from.read_exact(&mut said).unwrap();
            assert_eq!(&said, b"drawn");
        }

        fn started(&self) -> Vec<u32> {
            let tasks = std::fs::read_dir(format!("/proc/{}/task", self.0.id())).unwrap();
            tasks
                .filter_map(|task| std::fs::read_to_string(task.ok()?.path().join("children")).ok())
                .flat_map(|ids| {
                    let ids = ids.split_whitespace().map(|id| id.parse().unwrap());
                    ids.collect::<Vec<_>>()
                })
                .collect()
        }
    }

    fn runs(id: u32) -> bool {
        // The state follows the name, which stands in brackets. `Z`: has ended, and nobody asked.
        std::fs::read_to_string(format!("/proc/{id}/stat"))
            .is_ok_and(|stat| !stat.rsplit(')').next().unwrap().starts_with(" Z"))
    }

    /// How long it has used the processor, in hundredths of a second.
    fn worked(id: u32) -> u64 {
        let stat = std::fs::read_to_string(format!("/proc/{id}/stat")).unwrap();
        let after_name = stat.rsplit(')').next().unwrap();
        after_name
            .split_whitespace()
            .nth(11)
            .unwrap()
            .parse()
            .unwrap()
    }

    fn wait_for(what: impl Fn() -> bool) {
        let start = std::time::Instant::now();
        while !what() {
            assert!(start.elapsed() < LONG, "it never came");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_reader_ends_with_its_app_whatever_it_does() {
        let app = app("own", endless_svg());
        wait_for(|| !app.started().is_empty());
        let reader = app.started()[0];
        // It is drawing by then: starting takes no such time.
        wait_for(|| worked(reader) > 20);
        drop(app);
        wait_for(|| !runs(reader));
    }

    #[test]
    fn a_reader_stays_a_while_and_not_longer() {
        let mut stays = app("own", svg(9, ""));
        stays.wait_until_drawn();
        assert_eq!(stays.started().len(), 1);
        let mut ends = app("not idle", svg(9, ""));
        ends.wait_until_drawn();
        wait_for(|| ends.started().is_empty());
    }
}
