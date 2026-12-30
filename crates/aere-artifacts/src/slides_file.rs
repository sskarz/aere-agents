// Changed for Aere Agents: new here.
//! Slides as a PowerPoint file (.pptx), written by Aere itself: for each slide a picture of all that isn't words as its background, and the
//! words on it as text that can be changed. A .pptx is a ZIP of XML files (ECMA-376); this writes the few that have to be there, as today's app
//! does (`SlidesFile.swift`).
//!
//! What a slide says comes from the agent's page: numbers are held to what PowerPoint takes, and words can't end the XML they stand in.

use crate::design::SLIDE;
use crate::problem::Problem;
use serde_json::Value;
use std::fmt::Write as _;
use std::io::{self, Write as _};

/// Read in a slide's page, in a world of Aere's own: says its words ([`Words::all`]) and takes them out of what is drawn next.
pub const SLIDE_WORDS: &str = include_str!("../assets/canvas/slide-words.js");

/// How many blocks of words a slide has.
const MOST_BLOCKS: usize = 400;
/// And how many pieces that look alike they are in, and what the page says of them in all. A page can make up as many as it likes.
const MOST_RUNS: usize = 4_000;
const MOST_SAID: usize = 2_000_000;

/// Words on a slide, where and how they stand. All measures are the page's own pixels.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Words {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    /// "left", "center", "right" or "justify".
    align: String,
    line_height: f64,
    /// All on one line: it stays there with another font, too.
    is_line: bool,
    runs: Vec<Run>,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Run {
    /// "\n": the line ends here.
    text: String,
    /// As CSS says it: `"Bricolage Grotesque", sans-serif`.
    font: String,
    size: f64,
    is_bold: bool,
    is_italic: bool,
    is_underlined: bool,
    /// Red, green, blue (0…255) and how solid (0…1).
    colour: [f64; 4],
    spacing: f64,
}

/// One slide of a file.
pub struct Slide {
    pub name: String,
    /// All of it but its words, as a PNG.
    pub picture: Vec<u8>,
    pub words: Vec<Words>,
}

impl Words {
    /// What [`SLIDE_WORDS`] said. An error: not that, or more than a slide has room for.
    pub fn all(said: &str) -> Result<Vec<Self>, Problem> {
        let none = || Problem::Failed("The words couldn’t be read.".into());
        if said.len() > MOST_SAID {
            return Err(none());
        }
        let said: Value = serde_json::from_str(said).unwrap_or_default();
        let blocks = said.as_array().ok_or_else(none)?;
        let runs = |block: &Value| block["runs"].as_array().map_or(0, Vec::len);
        if blocks.iter().map(runs).sum::<usize>() > MOST_RUNS {
            return Err(none());
        }
        Ok(blocks.iter().take(MOST_BLOCKS).map(Self::of).collect())
    }

    fn of(said: &Value) -> Self {
        let runs = said["runs"].as_array().into_iter().flatten();
        Self {
            x: number(&said["x"]),
            y: number(&said["y"]),
            width: number(&said["width"]),
            height: number(&said["height"]),
            align: text(&said["align"]),
            line_height: number(&said["lineHeight"]),
            is_line: said["isLine"] == true,
            runs: runs.map(Run::of).collect(),
        }
    }

    fn xml(&self, id: usize) -> String {
        let side = match &*self.align {
            "center" => "ctr",
            "right" => "r",
            "justify" => "just",
            _ => "l",
        };
        // (Another font may be wider: a little room, on the sides where it doesn't show.)
        let room = if self.is_line { 0. } else { self.width * 0.015 };
        let x = match side {
            "ctr" => self.x - room / 2.,
            "r" => self.x - room,
            _ => self.x,
        };
        let mut said = String::new();
        let mut runs = String::new();
        for run in &self.runs {
            said += &run.text;
            let (how, inside) = run.look();
            runs += &match &*run.text {
                "\n" => format!("<a:br><a:rPr {how}>{inside}</a:rPr></a:br>"),
                text => format!(
                    "<a:r><a:rPr {how}>{inside}</a:rPr><a:t>{}</a:t></a:r>",
                    escape(text)
                ),
            };
        }
        let name: String = said.chars().take(40).collect();
        format!(
            "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"{name}\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr>\
             <p:spPr><a:xfrm><a:off x=\"{x}\" y=\"{y}\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>\
             <a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:noFill/></p:spPr>\
             <p:txBody><a:bodyPr wrap=\"{wrap}\" lIns=\"0\" tIns=\"0\" rIns=\"0\" bIns=\"0\" rtlCol=\"0\" anchor=\"t\"><a:noAutofit/></a:bodyPr>\
             <a:lstStyle/><a:p><a:pPr marL=\"0\" indent=\"0\" algn=\"{side}\"><a:lnSpc><a:spcPts val=\"{line}\"/></a:lnSpc>\
             <a:spcBef><a:spcPts val=\"0\"/></a:spcBef><a:spcAft><a:spcPts val=\"0\"/></a:spcAft><a:buNone/></a:pPr>\
             {runs}</a:p></p:txBody></p:sp>",
            name = escape(&name),
            x = emu(x),
            y = emu(self.y),
            cx = emu(self.width + room).max(1),
            cy = emu(self.height).max(1),
            wrap = if self.is_line { "none" } else { "square" },
            line = hundredths(self.line_height, 100., 158_400.),
        )
    }
}

impl Run {
    fn of(said: &Value) -> Self {
        let colour = |at: usize| said["colour"].get(at).map_or(0., number);
        Self {
            text: text(&said["text"]),
            font: typeface(said["font"].as_str().unwrap_or_default()),
            size: number(&said["size"]),
            is_bold: said["isBold"] == true,
            is_italic: said["isItalic"] == true,
            is_underlined: said["isUnderlined"] == true,
            colour: [
                colour(0),
                colour(1),
                colour(2),
                said["colour"].get(3).map_or(1., number),
            ],
            spacing: number(&said["spacing"]),
        }
    }

    /// Its attributes, and what stands inside.
    fn look(&self) -> (String, String) {
        let [r, g, b] = [0, 1, 2].map(|at| clamped(self.colour[at], 0., 255.).round() as u8);
        let solid = clamped(self.colour[3], 0., 1.);
        let alpha = match solid < 0.995 {
            true => format!("<a:alpha val=\"{}\"/>", (solid * 100_000.) as i64),
            false => String::new(),
        };
        let mut how = format!(
            "lang=\"en-US\" sz=\"{}\" b=\"{}\" i=\"{}\"",
            hundredths(self.size, 100., 400_000.),
            u8::from(self.is_bold),
            u8::from(self.is_italic),
        );
        if self.is_underlined {
            how += " u=\"sng\"";
        }
        if self.spacing.abs() > 0.01 {
            let spacing = hundredths(self.spacing, -40_000., 40_000.);
            _ = write!(how, " spc=\"{spacing}\"");
        }
        how += " dirty=\"0\"";
        let font = escape(&typeface(&self.font));
        let inside = format!(
            "<a:solidFill><a:srgbClr val=\"{r:02X}{g:02X}{b:02X}\">{alpha}</a:srgbClr></a:solidFill>\
             <a:latin typeface=\"{font}\"/><a:ea typeface=\"{font}\"/><a:cs typeface=\"{font}\"/>"
        );
        (how, inside)
    }
}

/// The file. `made_ms`: when, since 1970.
pub fn power_point(slides: &[Slide], title: &str, made_ms: i64) -> Result<Vec<u8>, Problem> {
    packed(slides, title, made_ms)
        .map_err(|error| Problem::Failed(format!("Aere couldn’t pack it: {error}.")))
}

struct Pack {
    zip: zip::ZipWriter<io::Cursor<Vec<u8>>>,
    options: zip::write::SimpleFileOptions,
}

impl Pack {
    /// (Its XML is pressed together: where it isn't, a Mac's Quick Look gives every slide the first one's picture.)
    fn add(&mut self, name: &str, body: &str) -> zip::result::ZipResult<()> {
        let options = self
            .options
            .compression_method(zip::CompressionMethod::Deflated);
        self.zip.start_file(name, options)?;
        self.zip
            .write_all(b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n")?;
        Ok(self.zip.write_all(body.as_bytes())?)
    }

    fn relate(&mut self, name: &str, all: &[(String, &str, String)]) -> zip::result::ZipResult<()> {
        let mut body = "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">".to_owned();
        for (id, kind, target) in all {
            let kind = match kind.starts_with("http") {
                true => (*kind).to_owned(),
                false => format!("{OFFICE}/{kind}"),
            };
            _ = write!(
                body,
                "<Relationship Id=\"{id}\" Type=\"{kind}\" Target=\"{target}\"/>"
            );
        }
        self.add(name, &(body + "</Relationships>"))
    }
}

fn related(
    id: usize,
    kind: &'static str,
    target: impl Into<String>,
) -> (String, &'static str, String) {
    (format!("rId{id}"), kind, target.into())
}

fn packed(slides: &[Slide], title: &str, made_ms: i64) -> zip::result::ZipResult<Vec<u8>> {
    let (year, month, day, hour, minute, second) = clock(made_ms);
    let two = |part: i64| u8::try_from(part).unwrap_or(0);
    let at = zip::DateTime::from_date_and_time(
        u16::try_from(year).unwrap_or(1980),
        two(month),
        two(day),
        two(hour),
        two(minute),
        two(second),
    );
    let mut pack = Pack {
        zip: zip::ZipWriter::new(io::Cursor::new(Vec::new())),
        options: zip::write::SimpleFileOptions::default()
            .last_modified_time(at.unwrap_or_default()),
    };

    let part = "application/vnd.openxmlformats-officedocument.presentationml.";
    let mut kinds = "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
        <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
        <Default Extension=\"xml\" ContentType=\"application/xml\"/><Default Extension=\"png\" ContentType=\"image/png\"/>"
        .to_owned();
    let mut is = |name: &str, kind: &str| {
        _ = write!(
            kinds,
            "<Override PartName=\"/{name}\" ContentType=\"{kind}\"/>"
        );
    };
    is(
        "ppt/presentation.xml",
        &format!("{part}presentation.main+xml"),
    );
    is(
        "ppt/slideMasters/slideMaster1.xml",
        &format!("{part}slideMaster+xml"),
    );
    is(
        "ppt/slideLayouts/slideLayout1.xml",
        &format!("{part}slideLayout+xml"),
    );
    is(
        "ppt/theme/theme1.xml",
        "application/vnd.openxmlformats-officedocument.theme+xml",
    );
    is(
        "docProps/core.xml",
        "application/vnd.openxmlformats-package.core-properties+xml",
    );
    is(
        "docProps/app.xml",
        "application/vnd.openxmlformats-officedocument.extended-properties+xml",
    );
    for number in 1..=slides.len() {
        is(
            &format!("ppt/slides/slide{number}.xml"),
            &format!("{part}slide+xml"),
        );
    }
    kinds += "</Types>";
    pack.add("[Content_Types].xml", &kinds)?;
    let core =
        "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties";
    pack.relate(
        "_rels/.rels",
        &[
            related(1, "officeDocument", "ppt/presentation.xml"),
            related(2, core, "docProps/core.xml"),
            related(3, "extended-properties", "docProps/app.xml"),
        ],
    )?;
    let day = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z");
    pack.add(
        "docProps/core.xml",
        &format!(
            "<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" \
             xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\" \
             xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><dc:title>{}</dc:title>\
             <dcterms:created xsi:type=\"dcterms:W3CDTF\">{day}</dcterms:created>\
             <dcterms:modified xsi:type=\"dcterms:W3CDTF\">{day}</dcterms:modified></cp:coreProperties>",
            escape(title)
        ),
    )?;
    pack.add(
        "docProps/app.xml",
        &format!(
            "<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\">\
             <Application>Aere</Application><Slides>{}</Slides></Properties>",
            slides.len()
        ),
    )?;

    let mut list = String::new();
    let mut parts = vec![
        related(1, "slideMaster", "slideMasters/slideMaster1.xml"),
        related(2, "theme", "theme/theme1.xml"),
    ];
    for number in 1..=slides.len() {
        _ = write!(
            list,
            "<p:sldId id=\"{}\" r:id=\"rId{}\"/>",
            255 + number,
            number + 2
        );
        parts.push(related(
            number + 2,
            "slide",
            format!("slides/slide{number}.xml"),
        ));
    }
    if !list.is_empty() {
        list = format!("<p:sldIdLst>{list}</p:sldIdLst>");
    }
    let (wide, tall) = (emu(SLIDE.0), emu(SLIDE.1));
    pack.add(
        "ppt/presentation.xml",
        &format!(
            "<p:presentation {SPACES} saveSubsetFonts=\"1\"><p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rId1\"/></p:sldMasterIdLst>\
             {list}<p:sldSz cx=\"{wide}\" cy=\"{tall}\"/><p:notesSz cx=\"6858000\" cy=\"9144000\"/></p:presentation>"
        ),
    )?;
    pack.relate("ppt/_rels/presentation.xml.rels", &parts)?;
    pack.add("ppt/theme/theme1.xml", &theme())?;
    pack.add(
        "ppt/slideMasters/slideMaster1.xml",
        &format!(
            "<p:sldMaster {SPACES}><p:cSld><p:bg><p:bgRef idx=\"1001\"><a:schemeClr val=\"bg1\"/></p:bgRef></p:bg><p:spTree>{GROUP}</p:spTree></p:cSld>\
             <p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" \
             accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/>\
             <p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rId1\"/></p:sldLayoutIdLst>\
             <p:txStyles><p:titleStyle/><p:bodyStyle/><p:otherStyle/></p:txStyles></p:sldMaster>"
        ),
    )?;
    pack.relate(
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        &[
            related(1, "slideLayout", "../slideLayouts/slideLayout1.xml"),
            related(2, "theme", "../theme/theme1.xml"),
        ],
    )?;
    pack.add(
        "ppt/slideLayouts/slideLayout1.xml",
        &format!(
            "<p:sldLayout {SPACES} type=\"blank\" preserve=\"1\"><p:cSld name=\"Blank\"><p:spTree>{GROUP}</p:spTree></p:cSld>\
             <p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"
        ),
    )?;
    pack.relate(
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
        &[related(
            1,
            "slideMaster",
            "../slideMasters/slideMaster1.xml",
        )],
    )?;
    for (number, slide) in (1..).zip(slides) {
        // (A picture is pressed together already.)
        let stored = pack
            .options
            .compression_method(zip::CompressionMethod::Stored);
        pack.zip
            .start_file(format!("ppt/media/image{number}.png"), stored)?;
        pack.zip.write_all(&slide.picture)?;
        pack.relate(
            &format!("ppt/slides/_rels/slide{number}.xml.rels"),
            &[
                related(1, "slideLayout", "../slideLayouts/slideLayout1.xml"),
                related(2, "image", format!("../media/image{number}.png")),
            ],
        )?;
        let words: String = (2..)
            .zip(&slide.words)
            .map(|(id, words)| words.xml(id))
            .collect();
        pack.add(
            &format!("ppt/slides/slide{number}.xml"),
            &format!(
                "<p:sld {SPACES}><p:cSld name=\"{}\"><p:bg><p:bgPr><a:blipFill dpi=\"0\" rotWithShape=\"1\"><a:blip r:embed=\"rId2\"/><a:srcRect/>\
                 <a:stretch><a:fillRect/></a:stretch></a:blipFill><a:effectLst/></p:bgPr></p:bg><p:spTree>{GROUP}{words}</p:spTree></p:cSld>\
                 <p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>",
                escape(&slide.name)
            ),
        )?;
    }
    Ok(pack.zip.finish()?.into_inner())
}

/// The first font a page asks for. The system's own have no name anywhere else: one that every computer has stands in.
fn typeface(font: &str) -> String {
    let first = font.split(',').next().unwrap_or_default();
    let first = first.trim_matches([' ', '"', '\'']);
    match &*first.to_lowercase() {
        "" | "system-ui" | "-apple-system" | "blinkmacsystemfont" | "sans-serif"
        | "ui-sans-serif" | "ui-rounded" | ".applesystemuifont" => "Arial".to_owned(),
        "serif" | "ui-serif" => "Georgia".to_owned(),
        "monospace" | "ui-monospace" => "Courier New".to_owned(),
        _ => first.chars().take(60).collect(),
    }
}

fn number(said: &Value) -> f64 {
    said.as_f64().unwrap_or_default()
}

fn text(said: &Value) -> String {
    said.as_str().unwrap_or_default().to_owned()
}

fn clamped(value: f64, low: f64, high: f64) -> f64 {
    if value.is_finite() {
        value.clamp(low, high)
    } else {
        low
    }
}

/// A pixel is 9,525 of PowerPoint's units, and 0.75 points.
fn emu(value: f64) -> i64 {
    (clamped(value, -100_000., 100_000.) * 9_525.).round() as i64
}

fn hundredths(value: f64, low: f64, high: f64) -> i64 {
    clamped(value * 75., low, high).round() as i64
}

/// (What XML can't hold is left out.)
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\t' | '\n' | '\r' => out.push(' '),
            '\0'..='\x1F' | '\u{FFFE}' | '\u{FFFF}' => {}
            _ => out.push(character),
        }
    }
    out
}

/// Year, month, day, hour, minute, second (UTC).
fn clock(ms: i64) -> (i64, i64, i64, i64, i64, i64) {
    let seconds = ms.div_euclid(1_000);
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // (Years that begin in March: a leap day is a year's last.)
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day, rest / 3_600, rest / 60 % 60, rest % 60)
}

const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const SPACES: &str = "xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
    xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
    xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"";
const GROUP: &str = "<p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/>\
    <a:ext cx=\"0\" cy=\"0\"/><a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr>";

fn theme() -> String {
    let colours = [
        ("dk1", "161512"),
        ("lt1", "FFFFFF"),
        ("dk2", "6B675D"),
        ("lt2", "F5F4EF"),
        ("accent1", "C8281E"),
        ("accent2", "2B5FC1"),
        ("accent3", "12443F"),
        ("accent4", "F2B632"),
        ("accent5", "8E5BB5"),
        ("accent6", "6B675D"),
        ("hlink", "2B5FC1"),
        ("folHlink", "8E5BB5"),
    ];
    let fill = "<a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>";
    let font = "<a:latin typeface=\"Arial\"/><a:ea typeface=\"\"/><a:cs typeface=\"\"/>";
    let three = fill.repeat(3);
    let mut all = "<a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" name=\"Aere\"><a:themeElements><a:clrScheme name=\"Aere\">"
        .to_owned();
    for (name, colour) in colours {
        _ = write!(all, "<a:{name}><a:srgbClr val=\"{colour}\"/></a:{name}>");
    }
    _ = write!(
        all,
        "</a:clrScheme><a:fontScheme name=\"Aere\"><a:majorFont>{font}</a:majorFont><a:minorFont>{font}</a:minorFont></a:fontScheme>\
         <a:fmtScheme name=\"Aere\"><a:fillStyleLst>{three}</a:fillStyleLst><a:lnStyleLst>"
    );
    for width in [6_350, 12_700, 19_050] {
        _ = write!(all, "<a:ln w=\"{width}\">{fill}</a:ln>");
    }
    all += "</a:lnStyleLst><a:effectStyleLst>";
    all += &"<a:effectStyle><a:effectLst/></a:effectStyle>".repeat(3);
    _ = write!(
        all,
        "</a:effectStyleLst><a:bgFillStyleLst>{three}</a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"
    );
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;
    use std::io::Read as _;

    fn files(file: Vec<u8>) -> HashMap<String, Vec<u8>> {
        let mut zip = zip::ZipArchive::new(io::Cursor::new(file)).unwrap();
        let mut all = HashMap::new();
        for at in 0..zip.len() {
            let mut one = zip.by_index(at).unwrap();
            // (Quick Look shows the first slide's picture on every slide where the XML isn't pressed together.)
            let name = one.name().unwrap().into_owned();
            let how = match name.ends_with(".png") {
                true => zip::CompressionMethod::Stored,
                false => zip::CompressionMethod::Deflated,
            };
            assert_eq!(one.compression(), how, "{name}");
            let mut bytes = Vec::new();
            one.read_to_end(&mut bytes).unwrap();
            all.insert(name, bytes);
        }
        all
    }

    /// Every tag that is opened is closed, in turn, and no text has a sign of its own meaning in it.
    fn is_sound(xml: &str) -> bool {
        let Some(mut rest) =
            xml.strip_prefix("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n")
        else {
            return false;
        };
        let mut open = Vec::new();
        while let Some(at) = rest.find('<') {
            let Some(end) = rest[at..].find('>') else {
                return false;
            };
            let (words, tag) = (&rest[..at], &rest[at + 1..at + end]);
            let odd = |c: char| c.is_control() || c == '>';
            if words.contains(odd) || tag.contains('<') || tag.matches('"').count() % 2 == 1 {
                return false;
            }
            rest = &rest[at + end + 1..];
            let name = tag
                .trim_start_matches('/')
                .split([' ', '/'])
                .next()
                .unwrap();
            if tag.starts_with('/') {
                if open.pop() != Some(name) {
                    return false;
                }
            } else if !tag.ends_with('/') {
                open.push(name);
            }
        }
        open.is_empty() && rest.is_empty()
    }

    fn after<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
        let parts = text.split(name).skip(1);
        parts.map(|part| part.split('"').next().unwrap()).collect()
    }

    #[test]
    fn a_page_says_no_more_than_a_slide_has_room_for() {
        let run = |text: &str, font: &str| json!({ "text": text, "font": font, "size": 20 });
        let block = |runs: Vec<Value>| json!([{ "x": 1, "runs": runs }]).to_string();
        assert!(Words::all(&block(vec![run("a", "Arial"); MOST_RUNS])).is_ok());
        assert!(Words::all(&block(vec![run("a", "Arial"); MOST_RUNS + 1])).is_err());
        assert!(Words::all(&block(vec![run(&"a".repeat(MOST_SAID), "Arial")])).is_err());
        // (Half a character, and a page that said nothing.)
        assert!(Words::all("[{\"runs\": [{\"text\": \"\\ud83d\"}]}]").is_err());
        assert!(Words::all("").is_err());
        let words = Words::all(&block(vec![run("a", &"Q".repeat(9_000))])).unwrap();
        assert_eq!(words[0].runs[0].font.len(), 60);
    }

    #[test]
    fn every_part_is_there_and_can_be_read() {
        let said = serde_json::json!([{
            "x": 80, "y": 72, "width": 900, "height": 68, "align": "center", "lineHeight": 68, "isLine": true,
            "runs": [
                { "text": "Tea & <kettles>\u{0}\u{1F}", "font": "\"Bricolage \\\"Grotesque\", serif", "size": 68, "isBold": true,
                  "colour": [18, 68, 63, 0.5], "spacing": -1.36 },
                { "text": "\n" },
                { "text": "“ü” 🍵", "font": "system-ui", "size": 1e300, "colour": ["no"] },
                7,
            ],
        }, "no words"]);
        let slide = |name: &str, words: Vec<Words>| Slide {
            name: name.into(),
            picture: vec![1, 2, 3],
            words,
        };
        let slides = [
            slide("A \"b\"", Words::all(&said.to_string()).unwrap()),
            slide("Two", Vec::new()),
        ];
        let all = files(power_point(&slides, "Plan <1>", 1_798_632_000_000).unwrap());
        assert_eq!(all["ppt/media/image2.png"], [1, 2, 3]);
        let text = |name: &str| String::from_utf8(all[name].clone()).unwrap();
        for name in all.keys().filter(|name| !name.ends_with(".png")) {
            assert!(is_sound(&text(name)), "{name}: {}", text(name));
        }

        // What the list of contents and the relations name is there.
        let contents = text("[Content_Types].xml");
        let named = after(&contents, "PartName=\"/");
        assert!(named.contains(&"ppt/slides/slide2.xml"));
        for name in named {
            assert!(all.contains_key(name), "{name}");
        }
        for name in all.keys().filter(|name| name.ends_with(".rels")) {
            let folder = name.split("_rels/").next().unwrap();
            for target in after(&text(name), "Target=\"") {
                let mut whole: Vec<_> = folder.split('/').filter(|part| !part.is_empty()).collect();
                for part in target.split('/') {
                    match part {
                        ".." => _ = whole.pop(),
                        part => whole.push(part),
                    }
                }
                assert!(all.contains_key(&whole.join("/")), "{name}: {target}");
            }
        }
        let slide = text("ppt/slides/slide1.xml");
        for part in [
            "<a:t>Tea &amp; &lt;kettles&gt;</a:t>",
            "<a:t>“ü” 🍵</a:t>",
            "sz=\"5100\" b=\"1\"",
            "sz=\"400000\"",
            "spc=\"-102\"",
            "<a:srgbClr val=\"12443F\"><a:alpha val=\"50000\"/>",
            "<a:off x=\"762000\" y=\"685800\"/>",
            "algn=\"ctr\"",
            "wrap=\"none\"",
        ] {
            assert!(slide.contains(part), "{part}: {slide}");
        }
        let made = "<dcterms:created xsi:type=\"dcterms:W3CDTF\">2026-12-30T";
        assert!(text("docProps/core.xml").contains(made));
    }

    #[test]
    fn fonts_are_ones_that_every_computer_has() {
        let fonts = [
            ("system-ui, sans-serif", "Arial"),
            ("\"Bricolage Grotesque\", serif", "Bricolage Grotesque"),
            ("ui-serif", "Georgia"),
            ("monospace", "Courier New"),
            ("", "Arial"),
        ];
        for (asked, there) in fonts {
            assert_eq!(typeface(asked), there);
        }
    }

    #[test]
    fn a_day_is_the_right_one() {
        assert_eq!(clock(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(clock(951_827_696_000), (2000, 2, 29, 12, 34, 56));
        assert_eq!(clock(1_798_632_000_000), (2026, 12, 30, 12, 0, 0));
        assert_eq!(clock(-1_000), (1969, 12, 31, 23, 59, 59));
    }

    #[test]
    fn what_isnt_a_list_has_no_words() {
        assert!(Words::all("{}").is_err() && Words::all("").is_err());
        assert!(Words::all("[]").unwrap().is_empty());
    }
}
