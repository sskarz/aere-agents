//! Reads documents (Word, spreadsheets, slides, PDF) and draws SVGs in a process of its own.
//!
//! A document can come from anyone, and what reads it is a lot of code by many people. A file of a few kilobytes can ask for more
//! memory than there is, and an allocation that fails ends the whole program. So the app starts itself once more as a reader
//! ([`is_reader`], [`serve`]), hands it the file and gets back what to show. The reader may use so much memory ([`Limits`]) and take so
//! long; if it goes past that or falls over, that document isn't shown and the app goes on. What a document took is gone from memory
//! with its reader.
//!
//! A program that wants this
//!
//! - has [`Memory`] as its global allocator, or [`serve`] refuses to work,
//! - calls [`serve`] first thing in `main` if [`is_reader`] says so,
//! - and else [`read_in_own_process`] once. Without it, and in a browser, documents are read in the program itself.
//!
//! The reader of a PDF stays for the next page, and one for all SVGs for the next of them, until nothing was asked for a while
//! ([`Limits::idle`]). A reader ends when the app does, whatever it is doing. Whoever waits for an answer holds no thread, and an
//! answer nobody waits for any more isn't worked out.
//!
//! # What a reader may still do
//!
//! The same on Linux, macOS and Windows: it is a process of the person's, and the system holds it back from nothing. What limits it is
//! its own code.
//!
//! - **Files:** it is told no path. It gets the document's bytes and opens nothing but the system's fonts, for text in an SVG. Links to
//!   files in a document or an SVG aren't followed.
//! - **Network:** nothing in it connects.
//! - **Memory and time:** [`Limits`]; the app ends it when its time is over. It uses one processor.
//!
//! So a fault that ends or stalls it costs that document. A fault that lets a document run its own code in it would still have the
//! person's rights: a sandbox of the system's around it is not built.
//!
//! When it ends or takes too long, the app says in the document's place that it can't be shown, takes too long or needs too much
//! memory. The next page, or the next SVG, gets a new reader.

#![deny(clippy::undocumented_unsafe_blocks)]

use loft_docs::pdf::{PageImage, PageText, PdfDoc, Pin};
use loft_docs::{Deck, DocKind, Document, WordDoc, Workbook};

#[cfg(not(target_family = "wasm"))]
mod memory;
#[cfg(not(target_family = "wasm"))]
mod process;
mod svg;
mod tile;

#[cfg(not(target_family = "wasm"))]
pub use memory::{Memory, release_unused};
#[cfg(not(target_family = "wasm"))]
pub use process::{Limits, Program, Svgs, is_reader, read_in_own_process, serve};

pub use svg::Drawing;
pub use tile::{fills, is_unpacked_here, tile};

/// What a file turned out to hold.
#[derive(Debug)]
pub enum Opened {
    Word(WordDoc),
    Spreadsheet(Workbook),
    Slides(Deck),
    Pdf(Pdf),
}

impl From<Document> for Opened {
    fn from(document: Document) -> Self {
        match document {
            Document::Word(word) => Self::Word(word),
            Document::Spreadsheet(book) => Self::Spreadsheet(book),
            Document::Slides(deck) => Self::Slides(deck),
            Document::Pdf(pdf) => Self::Pdf(Pdf {
                pages: pdf.pages.clone(),
                truncated: pdf.truncated,
                source: Source::Here(pdf),
            }),
        }
    }
}

/// An open PDF file. Its pages are drawn and read when they are asked for.
#[derive(Debug)]
pub struct Pdf {
    /// Width and height of each page in points, as shown.
    pub pages: Vec<(f32, f32)>,
    /// The file has more pages than `pages` lists.
    pub truncated: bool,
    source: Source,
}

#[derive(Debug)]
enum Source {
    Here(PdfDoc),
    #[cfg(not(target_family = "wasm"))]
    Process(process::Reader),
}

impl Pdf {
    /// See [`PdfDoc::page_text`].
    pub async fn page_text(&self, index: usize) -> anyhow::Result<PageText> {
        match &self.source {
            Source::Here(pdf) => pdf.page_text(index),
            #[cfg(not(target_family = "wasm"))]
            Source::Process(reader) => reader.page_text(index).await,
        }
    }

    /// See [`PdfDoc::render`].
    pub async fn render(&self, index: usize, scale: f32) -> anyhow::Result<PageImage> {
        match &self.source {
            Source::Here(pdf) => pdf.render(index, scale),
            #[cfg(not(target_family = "wasm"))]
            Source::Process(reader) => reader.render(index, scale).await,
        }
    }

    /// See [`PdfDoc::render_marked_png`].
    pub async fn render_marked_png(
        &self,
        index: usize,
        width: u32,
        pins: &[Pin],
    ) -> anyhow::Result<Vec<u8>> {
        match &self.source {
            Source::Here(pdf) => pdf.render_marked_png(index, width, pins),
            #[cfg(not(target_family = "wasm"))]
            Source::Process(reader) => reader.render_marked_png(index, width, pins).await,
        }
    }
}

/// Read a document. `ext` is the file name's, see [`loft_docs::load_bytes`]. Where the program itself has to read it, this takes as
/// long as it takes: not for a window's own thread.
pub async fn open(kind: DocKind, ext: &str, bytes: Vec<u8>) -> anyhow::Result<Opened> {
    #[cfg(not(target_family = "wasm"))]
    if let Some(program) = process::program() {
        return program.open(kind, ext, bytes).await;
    }
    loft_docs::load_owned(kind, ext, bytes).map(Opened::from)
}

/// Draw an SVG. Not for a window's own thread, as [`open`].
pub async fn draw(svg: Vec<u8>) -> anyhow::Result<Drawing> {
    #[cfg(not(target_family = "wasm"))]
    if let Some(program) = process::program() {
        return program.draw(svg).await;
    }
    // In a browser nothing limits the page's memory.
    if cfg!(target_family = "wasm") {
        svg::draw_plain(&svg)
    } else {
        svg::draw(&svg)
    }
}
