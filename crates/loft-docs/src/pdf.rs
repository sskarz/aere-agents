// Changed for Aere Agents.
//! PDF: the size of every page, any page as a picture, and what a page
//! says and links to.
//!
//! Drawing is [hayro](https://github.com/LaurenzV/hayro)'s, on the CPU and in
//! Rust throughout, so it is the same on the desktop and in a browser. Fonts
//! a file does not embed are replaced by hayro's built-in ones.
//! Password-protected files are refused.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, bail};
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Device, DrawMode, DrawProps, Image, ImageDrawProps, InterpreterSettings,
    SoftMask,
};
use hayro::hayro_syntax::{Pdf, PdfData};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::peniko::ImageAlphaType;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use serde::{Deserialize, Serialize};

/// Files with more pages than this are cut off.
const MAX_PAGES: usize = 20_000;
/// A page is never drawn larger than this on either side.
pub const MAX_PAGE_PIXELS: f32 = 8_192.;

/// A PDF file, ready to have its pages drawn.
#[derive(Clone)]
pub struct PdfDoc {
    /// Width and height of each page in points, as shown (rotation applied).
    pub pages: Vec<(f32, f32)>,
    /// True when the file has more pages than [`pages`](Self::pages) lists.
    pub truncated: bool,
    pdf: Arc<Pdf>,
    /// Set if a malformed page panicked inside hayro (which could poison an
    /// internal lock in `pdf`); subsequent calls fall back to a fresh parse.
    poisoned: Arc<AtomicBool>,
}

impl PartialEq for PdfDoc {
    fn eq(&self, other: &Self) -> bool {
        let a: &[u8] = self.pdf.data().as_ref();
        let b: &[u8] = other.pdf.data().as_ref();
        self.pages == other.pages
            && self.truncated == other.truncated
            && (Arc::ptr_eq(&self.pdf, &other.pdf) || a == b)
    }
}

impl fmt::Debug for PdfDoc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let data: &[u8] = self.pdf.data().as_ref();
        f.debug_struct("PdfDoc")
            .field("pages", &self.pages.len())
            .field("data", &format_args!("<{} bytes>", data.len()))
            .finish()
    }
}

/// A drawn page: `width` × `height` pixels, four bytes each (red, green, blue,
/// alpha), on white, so every pixel is opaque.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageImage {
    pub width: u32,
    pub height: u32,
    #[serde(with = "serde_bytes")]
    pub rgba: Vec<u8>,
}

impl fmt::Debug for PageImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PageImage({}×{})", self.width, self.height)
    }
}

fn open(data: impl Into<PdfData>) -> anyhow::Result<Pdf> {
    Pdf::new(data).map_err(|err| match err {
        hayro::hayro_syntax::LoadPdfError::Decryption(_) => {
            anyhow::anyhow!("the PDF is password-protected")
        }
        _ => anyhow::anyhow!("the file is not a PDF this preview can read"),
    })
}

/// Largest image a page may hold, in pixels, before it is drawn. Images are
/// decoded at the size their file says, whatever size the page is drawn
/// at: a 724-byte PDF with a JBIG2 image saying 65535 × 65535 took 4.8 GB.
const MAX_IMAGE_PIXELS: u64 = 128 * 1024 * 1024;

/// Refuse a page whose images (in its XObjects, forms' included) say they
/// are larger than [`MAX_IMAGE_PIXELS`]: by their dictionary, and for JBIG2
/// by the size in the image data itself, which is what is decoded.
fn images_fit(resources: &hayro::hayro_syntax::page::Resources<'_>) -> anyhow::Result<()> {
    use hayro::hayro_syntax::object::{Array, Dict, Name, Stream};
    use hayro::hayro_syntax::page::Resources;
    fn walk(x_objects: &Dict<'_>, depth: usize, seen: &mut usize) -> anyhow::Result<()> {
        if depth > 8 {
            return Ok(());
        }
        for key in x_objects.keys() {
            *seen += 1;
            if *seen > 10_000 {
                bail!("this page has too many images to draw");
            }
            let Some(stream) = x_objects.get::<Stream<'_>>(key.as_ref()) else {
                continue;
            };
            let dict = stream.dict();
            let subtype = dict.get::<Name<'_>>(b"Subtype");
            match subtype.as_ref().map(|n| n.as_ref()) {
                Some(b"Image") => {
                    let side = |k: &[u8]| dict.get::<i64>(k).unwrap_or(0).max(0) as u64;
                    let mut pixels = side(b"Width").saturating_mul(side(b"Height"));
                    let is_jbig2 = match dict.get::<Name<'_>>(b"Filter") {
                        Some(name) => name.as_ref() == b"JBIG2Decode",
                        None => dict
                            .get::<Array<'_>>(b"Filter")
                            .and_then(|a| a.iter::<Name<'_>>().next())
                            .is_some_and(|n| n.as_ref() == b"JBIG2Decode"),
                    };
                    if is_jbig2 {
                        let data = stream.raw_data();
                        let settings = hayro_jbig2::DecodeSettings { strict: false };
                        if let Ok(page) = hayro_jbig2::Page::new_embedded(&data, None, &settings) {
                            pixels = pixels.max(
                                u64::from(page.width()).saturating_mul(u64::from(page.height())),
                            );
                        }
                    }
                    if pixels > MAX_IMAGE_PIXELS {
                        bail!("an image on this page is too large to draw");
                    }
                }
                Some(b"Form") => {
                    if let Some(resources) = dict.get::<Dict<'_>>(b"Resources") {
                        let inner = Resources::new(resources);
                        walk(&inner.x_objects, depth + 1, seen)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    walk(&resources.x_objects, 0, &mut 0)
}

/// A page's width or height in points: a number, and not past the largest page
/// there can be (200 inches, or as many as the file says one point is).
fn page_side(points: f32) -> f32 {
    if points.is_finite() {
        points.clamp(1., 100_000.)
    } else {
        1.
    }
}

pub fn parse(bytes: Vec<u8>) -> anyhow::Result<PdfDoc> {
    let pdf = Arc::new(open(bytes)?);
    let all = pdf.pages();
    let pages: Vec<(f32, f32)> = all
        .iter()
        .take(MAX_PAGES)
        .map(|p| {
            let (w, h) = p.render_dimensions();
            (page_side(w), page_side(h))
        })
        .collect();
    if pages.is_empty() {
        bail!("the PDF has no pages");
    }
    Ok(PdfDoc {
        truncated: all.len() > pages.len(),
        pages,
        pdf,
        poisoned: Arc::new(AtomicBool::new(false)),
    })
}

/// A piece of a page's text that reads in one go: a line, or the part of one
/// between wide gaps. Where it is, in points from the page's top left.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextSpan {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Where each character of `text` starts, from `x`, and last where the
    /// text ends: one more entry than `text` has characters.
    pub stops: Vec<f32>,
}

/// A place on a page that goes somewhere when clicked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub to: LinkTo,
}

/// Where a link goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LinkTo {
    /// A web address.
    Url(String),
    /// A page of the same document, from 0.
    Page(usize),
}

/// What a page says and links to, apart from how it looks.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PageText {
    /// In the order the page draws them, which is usually reading order.
    pub spans: Vec<TextSpan>,
    pub links: Vec<Link>,
}

/// A page keeps at most this many spans of text.
const MAX_SPANS: usize = 20_000;

/// Text carried by one glyph: single characters avoid a heap allocation per glyph.
enum GlyphText {
    Char(char),
    Many(String),
}

/// One glyph as the page draws it.
struct Placed {
    text: GlyphText,
    /// Where it starts and ends along its baseline, and the baseline's height.
    x: f64,
    end: f64,
    y: f64,
    size: f64,
}

/// Takes the page's drawing and keeps only its text.
#[derive(Default)]
struct TextCollector {
    glyphs: Vec<Placed>,
}

impl<'a> Device<'a> for TextCollector {
    fn draw_path(&mut self, _: &hayro::kurbo::BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode) {}
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}

    fn draw_glyph_run(
        &mut self,
        run: &hayro::hayro_interpret::font::GlyphRun<'_, 'a>,
        props: DrawProps<'a>,
        // Text drawn invisibly is still text: it is how a scanned page carries what it says.
        _: &DrawMode,
    ) {
        use hayro::hayro_interpret::font::Glyph;
        use hayro::hayro_interpret::hayro_cmap::BfString;
        for glyph in run.glyphs() {
            if self.glyphs.len() >= MAX_SPANS * 40 {
                return;
            }
            let Some(unicode) = glyph.as_unicode() else {
                continue;
            };
            let text = match unicode {
                BfString::Char(c) => GlyphText::Char(c),
                BfString::String(s) => GlyphText::Many(s),
            };
            // Glyph space is a thousandth of the font size.
            let [a, b, c, d, e, f] = (props.transform * glyph.transform()).as_coeffs();
            let size = (c * c + d * d).sqrt() * 1000.;
            // Only text that runs left to right on a level line is kept.
            if size < 0.5 || a <= 0. || b.abs() > a.abs() * 0.2 {
                continue;
            }
            let advance = match &**glyph {
                Glyph::Outline(g) => g.advance_width(),
                Glyph::Type3(g) => g.advance_width(),
            }
            .map(|w| w as f64)
            .unwrap_or(500.);
            self.glyphs.push(Placed {
                text,
                x: e,
                end: e + a * advance,
                y: f,
                size,
            });
        }
    }
}

/// Glyphs in drawing order, joined into spans: glyphs on one baseline that
/// follow each other closely, with a space where the page leaves one.
fn spans(glyphs: Vec<Placed>) -> Vec<TextSpan> {
    struct Open {
        text: String,
        /// Where each character starts along the baseline.
        starts: Vec<f64>,
        x: f64,
        end: f64,
        y: f64,
        size: f64,
    }
    impl Open {
        /// Adds a glyph's characters, sharing its width between them.
        fn push_str(&mut self, text: &str, from: f64, to: f64) {
            let n = text.chars().count().max(1) as f64;
            for (i, _) in text.chars().enumerate() {
                self.starts.push(from + (to - from) * i as f64 / n);
            }
            self.text.push_str(text);
        }

        fn push_glyph(&mut self, text: &GlyphText, from: f64, to: f64) {
            match text {
                GlyphText::Char(c) => {
                    self.starts.push(from);
                    self.text.push(*c);
                }
                GlyphText::Many(s) => self.push_str(s, from, to),
            }
        }
    }
    let mut out = Vec::new();
    let mut open: Option<Open> = None;
    let close = |open: Option<Open>, out: &mut Vec<TextSpan>| {
        let Some(mut o) = open else { return };
        // Spaces at the end are not part of the line.
        while o.text.ends_with(char::is_whitespace) {
            o.text.pop();
            o.end = o.starts.pop().unwrap_or(o.end);
        }
        if o.text.trim().is_empty() || out.len() >= MAX_SPANS {
            return;
        }
        let mut stops: Vec<f32> = o.starts.iter().map(|s| (s - o.x) as f32).collect();
        stops.push((o.end - o.x) as f32);
        out.push(TextSpan {
            text: o.text,
            x: o.x as f32,
            // A line of text reaches about four fifths of its size above the
            // baseline and a fifth below.
            y: (o.y - o.size * 0.8) as f32,
            w: (o.end - o.x).max(1.) as f32,
            h: o.size as f32,
            stops,
        });
    };
    for g in glyphs {
        let joins = open.as_ref().is_some_and(|o| {
            let gap = g.x - o.end;
            (g.y - o.y).abs() < o.size * 0.25
                && (g.size / o.size - 1.).abs() < 0.25
                && gap > -o.size * 0.5
                && gap < o.size * 1.5
        });
        if !joins {
            close(open.take(), &mut out);
            let mut o = Open {
                text: String::new(),
                starts: Vec::new(),
                x: g.x,
                end: g.end.max(g.x),
                y: g.y,
                size: g.size,
            };
            o.push_glyph(&g.text, g.x, g.end.max(g.x));
            open = Some(o);
            continue;
        }
        if let Some(o) = &mut open {
            // A gap the width of a space is one, where the page wrote none.
            let starts_space = match &g.text {
                GlyphText::Char(c) => *c == ' ',
                GlyphText::Many(s) => s.starts_with(' '),
            };
            if g.x - o.end > o.size * 0.18 && !o.text.ends_with(' ') && !starts_space {
                let from = o.end;
                o.push_str(" ", from, g.x);
            }
            let from = g.x.max(o.starts.last().copied().unwrap_or(g.x));
            o.push_glyph(&g.text, from, g.end.max(from));
            o.end = o.end.max(g.end);
        }
    }
    close(open, &mut out);
    out
}

/// A numbered mark on a page: where (fractions of the page's width and
/// height, from its top left) and the number shown in it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    pub x: f32,
    pub y: f32,
    pub n: u32,
    /// The area the mark is about, outlined: left, top, width and height as
    /// fractions of the page's. The mark itself still goes at `x`, `y`.
    pub area: Option<[f32; 4]>,
}

fn draw_page<'a>(
    pdf: &'a Pdf,
    cache: &RenderCache<'a>,
    index: usize,
    scale: f32,
) -> anyhow::Result<hayro::vello_cpu::Pixmap> {
    let page = pdf.pages().get(index).context("no such page")?;
    images_fit(page.resources())?;
    Ok(hayro::render(
        page,
        cache,
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        },
    ))
}

fn read_page_text(
    pdf: &Pdf,
    index: usize,
    page_of: &mut Option<HashMap<u32, usize>>,
) -> anyhow::Result<PageText> {
    use hayro::hayro_interpret::util::TransformExt as _;
    use hayro::hayro_interpret::{Context, InterpreterCache, interpret_page};
    use hayro::hayro_syntax::object::{Array, Dict, MaybeRef, Name, Rect, String as PdfString};

    let page = pdf.pages().get(index).context("no such page")?;
    // Points from the page's top left, as it is shown.
    let to_page = page.initial_transform(true).to_kurbo();
    let (w, h) = page.render_dimensions();
    let cache = InterpreterCache::new();
    let mut context = Context::new(
        to_page,
        hayro::kurbo::Rect::new(0., 0., w as f64, h as f64),
        &cache,
        page.xref(),
        InterpreterSettings::default(),
    );
    let mut collector = TextCollector::default();
    interpret_page(page, &mut context, &mut collector);

    let mut links = Vec::new();
    for annot in page
        .raw()
        .get::<Array<'_>>(&b"Annots"[..])
        .into_iter()
        .flat_map(|a| a.iter::<Dict<'_>>().collect::<Vec<_>>())
        .take(2_000)
    {
        let is_link = annot
            .get::<Name<'_>>(&b"Subtype"[..])
            .is_some_and(|n| &*n == b"Link");
        let Some(rect) = annot.get::<Rect>(&b"Rect"[..]).filter(|_| is_link) else {
            continue;
        };
        let action = annot.get::<Dict<'_>>(&b"A"[..]);
        let url = action
            .as_ref()
            .and_then(|a| a.get::<PdfString<'_>>(&b"URI"[..]))
            .map(|u| String::from_utf8_lossy(u.as_bytes()).trim().to_string())
            .and_then(|u| crate::docx::safe_url(&u))
            .map(LinkTo::Url);
        // Or a place in this document: build the page-number index lazily so
        // pages without internal links don't scan all pages of a large PDF.
        let to = url.or_else(|| {
            let dest = annot
                .get::<Array<'_>>(&b"Dest"[..])
                .or_else(|| action.as_ref()?.get::<Array<'_>>(&b"D"[..]))?;
            let obj = match dest.raw_iter().next()? {
                MaybeRef::Ref(r) => r.obj_number,
                MaybeRef::NotRef(_) => return None,
            };
            let map = page_of.get_or_insert_with(|| {
                pdf.pages()
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| Some((p.raw().obj_id()?.obj_number, i)))
                    .collect()
            });
            map.get(&obj).copied().map(LinkTo::Page)
        });
        let Some(to) = to else {
            continue;
        };
        let a = to_page * hayro::kurbo::Point::new(rect.x0, rect.y0);
        let b = to_page * hayro::kurbo::Point::new(rect.x1, rect.y1);
        links.push(Link {
            x: a.x.min(b.x) as f32,
            y: a.y.min(b.y) as f32,
            w: (a.x - b.x).abs() as f32,
            h: (a.y - b.y).abs() as f32,
            to,
        });
    }
    Ok(PageText {
        spans: spans(collector.glyphs),
        links,
    })
}

fn pixmap_to_page_image(pixmap: hayro::vello_cpu::Pixmap) -> PageImage {
    let (width, height) = (pixmap.width() as u32, pixmap.height() as u32);
    // Opaque WHITE background: premultiplied RGBA equals straight RGBA (zero copy).
    let rgba = pixmap.take_rgba8(ImageAlphaType::AlphaPremultiplied);
    PageImage {
        width,
        height,
        rgba,
    }
}

fn mark_and_encode(mut pixmap: hayro::vello_cpu::Pixmap, pins: &[Pin]) -> anyhow::Result<Vec<u8>> {
    let (pw, ph) = (pixmap.width() as usize, pixmap.height() as usize);
    let radius = (pw as f32 / 60.).clamp(9., 22.);
    let buf = pixmap.data_as_u8_slice_mut();
    for pin in pins {
        if let Some([x, y, w, h]) = pin.area {
            let (x0, y0) = (x.clamp(0., 1.) * pw as f32, y.clamp(0., 1.) * ph as f32);
            let x1 = (x + w).clamp(0., 1.) * pw as f32;
            let y1 = (y + h).clamp(0., 1.) * ph as f32;
            draw_outline(buf, (pw, ph), (x0, y0, x1, y1), (radius * 0.22).max(2.));
        }
    }
    for pin in pins {
        let cx = pin.x.clamp(0., 1.) * pw as f32;
        let cy = pin.y.clamp(0., 1.) * ph as f32;
        draw_pin(buf, (pw, ph), (cx, cy), radius, pin.n);
    }
    pixmap.into_png().context("cannot encode the page picture")
}

fn with_fresh_or_cached<T>(
    doc: &PdfDoc,
    err: &'static str,
    f: impl FnOnce(&Pdf) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let fresh = doc.poisoned.load(Ordering::Relaxed);
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let owned;
        let pdf: &Pdf = if fresh {
            owned = open(doc.pdf.data().clone())?;
            &owned
        } else {
            &doc.pdf
        };
        f(pdf)
    })) {
        Ok(res) => res,
        Err(_) => {
            doc.poisoned.store(true, Ordering::Relaxed);
            bail!("{err}")
        }
    }
}

/// Single-threaded rendering session for a [`PdfDoc`]: reuses hayro's font,
/// glyph and outline cache and the internal-link page map across pages.
pub struct PdfSession<'a> {
    doc: &'a PdfDoc,
    cache: RenderCache<'a>,
    page_of: Option<HashMap<u32, usize>>,
}

impl<'a> PdfSession<'a> {
    fn draw(&mut self, index: usize, scale: f32) -> anyhow::Result<hayro::vello_cpu::Pixmap> {
        if self.doc.poisoned.load(Ordering::Relaxed) {
            return self.doc.draw(index, scale);
        }
        let scale = self.doc.clamped_scale(index, scale)?;
        let pdf: &'a Pdf = &self.doc.pdf;
        let cache = &self.cache;
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            draw_page(pdf, cache, index, scale)
        })) {
            Ok(pixmap) => pixmap,
            Err(_) => {
                self.doc.poisoned.store(true, Ordering::Relaxed);
                self.cache = RenderCache::new();
                bail!("the page could not be drawn")
            }
        }
    }

    pub fn page_text(&mut self, index: usize) -> anyhow::Result<PageText> {
        if self.doc.poisoned.load(Ordering::Relaxed) {
            return self.doc.page_text(index);
        }
        self.doc.page_text_into(index, &mut self.page_of)
    }

    pub fn render(&mut self, index: usize, scale: f32) -> anyhow::Result<PageImage> {
        self.draw(index, scale).map(pixmap_to_page_image)
    }

    pub fn render_marked_png(
        &mut self,
        index: usize,
        width: u32,
        pins: &[Pin],
    ) -> anyhow::Result<Vec<u8>> {
        let &(w, _) = self.doc.pages.get(index).context("no such page")?;
        mark_and_encode(self.draw(index, width as f32 / w)?, pins)
    }
}

impl PdfDoc {
    /// Start a single-threaded session that caches fonts, glyphs and link maps
    /// across multiple page renders and text extractions.
    pub fn session(&self) -> PdfSession<'_> {
        PdfSession {
            doc: self,
            cache: RenderCache::new(),
            page_of: None,
        }
    }

    fn clamped_scale(&self, index: usize, scale: f32) -> anyhow::Result<f32> {
        let &(w, h) = self.pages.get(index).context("no such page")?;
        Ok(scale
            .min(MAX_PAGE_PIXELS / w)
            .min(MAX_PAGE_PIXELS / h)
            .max(0.01))
    }

    fn draw(&self, index: usize, scale: f32) -> anyhow::Result<hayro::vello_cpu::Pixmap> {
        let scale = self.clamped_scale(index, scale)?;
        // hayro reads whatever a file claims to be a PDF; a panic on a broken
        // one is an error here, as for the other document kinds.
        with_fresh_or_cached(self, "the page could not be drawn", |pdf| {
            let cache = RenderCache::new();
            draw_page(pdf, &cache, index, scale)
        })
    }

    fn page_text_into(
        &self,
        index: usize,
        page_of: &mut Option<HashMap<u32, usize>>,
    ) -> anyhow::Result<PageText> {
        if index >= self.pages.len() {
            bail!("no such page");
        }
        with_fresh_or_cached(self, "the page's text could not be read", |pdf| {
            read_page_text(pdf, index, page_of)
        })
    }

    /// What page `index` (from 0) says and links to.
    pub fn page_text(&self, index: usize) -> anyhow::Result<PageText> {
        self.page_text_into(index, &mut None)
    }

    /// Draws page `index` (from 0) at `scale` pixels per point. The scale is
    /// lowered when the page would come out larger than [`MAX_PAGE_PIXELS`].
    pub fn render(&self, index: usize, scale: f32) -> anyhow::Result<PageImage> {
        self.draw(index, scale).map(pixmap_to_page_image)
    }

    /// Page `index` as a PNG `width` pixels wide with `pins` drawn on it: a
    /// picture to show someone where on the page a note points.
    pub fn render_marked_png(
        &self,
        index: usize,
        width: u32,
        pins: &[Pin],
    ) -> anyhow::Result<Vec<u8>> {
        let &(w, _) = self.pages.get(index).context("no such page")?;
        mark_and_encode(self.draw(index, width as f32 / w)?, pins)
    }
}

/// The pin's colour: a red that shows on paper and on dark pages alike.
const PIN: [u8; 3] = [0xE5, 0x3E, 0x3E];

/// Digits 0–9, five rows of three bits each, top row first.
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

/// A rectangle's outline `thick` pixels wide in the pin's colour, onto opaque
/// RGBA.
fn draw_outline(
    buf: &mut [u8],
    (w, h): (usize, usize),
    (x0, y0, x1, y1): (f32, f32, f32, f32),
    thick: f32,
) {
    let t = thick.round().max(1.) as i64;
    let (x0, y0) = (x0.round() as i64, y0.round() as i64);
    let (x1, y1) = (x1.round() as i64, y1.round() as i64);
    if w == 0 || h == 0 || x0 > x1 || y0 > y1 {
        return;
    }
    let (max_x, max_y) = (w as i64 - 1, h as i64 - 1);
    let (cx0, cx1) = (x0.max(0), x1.min(max_x));
    let (cy0, cy1) = (y0.max(0), y1.min(max_y));
    if cx0 > cx1 || cy0 > cy1 {
        return;
    }
    let left_end = (x0 + t - 1).min(cx1);
    let right_start = (x1 - t + 1).max(cx0);
    for y in cy0..=cy1 {
        let mut fill = |from: i64, to: i64| {
            let (s, e) = (
                (y as usize * w + from as usize) * 4,
                (y as usize * w + to as usize + 1) * 4,
            );
            if from <= to
                && let Some(span) = buf.get_mut(s..e)
            {
                for px in span.as_chunks_mut::<4>().0 {
                    *px = [PIN[0], PIN[1], PIN[2], 255];
                }
            }
        };
        if y < y0 + t || y > y1 - t || left_end + 1 >= right_start {
            fill(cx0, cx1);
        } else {
            fill(cx0, left_end);
            fill(right_start, cx1);
        }
    }
}

/// A filled disc with a white rim and the number in white, onto opaque RGBA.
fn draw_pin(buf: &mut [u8], (w, h): (usize, usize), (cx, cy): (f32, f32), r: f32, n: u32) {
    let mut put = |x: i64, y: i64, rgb: [u8; 3], cover: f32| {
        if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 || cover <= 0. {
            return;
        }
        let i = (y as usize * w + x as usize) * 4;
        let Some(px) = buf.get_mut(i..i + 4) else {
            return;
        };
        let a = cover.min(1.);
        for c in 0..3 {
            px[c] = (px[c] as f32 * (1. - a) + rgb[c] as f32 * a).round() as u8;
        }
        px[3] = 255;
    };
    let rim = (r * 0.14).max(1.5);
    let reach = (r + rim + 1.).ceil() as i64;
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let (x, y) = (cx.floor() as i64 + dx, cy.floor() as i64 + dy);
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            // White out to the rim, then the disc over it, edges softened.
            put(x, y, [255, 255, 255], r + rim + 0.5 - d);
            put(x, y, PIN, r + 0.5 - d);
        }
    }
    let digits: Vec<usize> = n.to_string().bytes().map(|b| (b - b'0') as usize).collect();
    // Each digit is 3 cells wide with one cell between; fit them in the disc.
    let cells = digits.len() * 4 - 1;
    let cell = ((r * 1.3) / cells.max(5) as f32).max(1.);
    let (tw, th) = (cells as f32 * cell, 5. * cell);
    let (left, top) = (cx - tw / 2., cy - th / 2.);
    for (i, d) in digits.iter().enumerate() {
        for (row, bits) in DIGITS[*d].iter().enumerate() {
            for col in 0..3 {
                if bits & (0b100 >> col) == 0 {
                    continue;
                }
                let x0 = left + (i * 4 + col) as f32 * cell;
                let y0 = top + row as f32 * cell;
                for y in y0.floor() as i64..(y0 + cell).ceil() as i64 {
                    for x in x0.floor() as i64..(x0 + cell).ceil() as i64 {
                        put(x, y, [255, 255, 255], 1.);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_has_a_size_that_can_be_drawn() {
        for (says, side) in [
            (595., 595.),
            (0., 1.),
            (-5., 1.),
            (1e30, 100_000.),
            (f32::NAN, 1.),
            (f32::INFINITY, 1.),
        ] {
            assert_eq!(page_side(says), side, "{says}");
        }
    }
}
