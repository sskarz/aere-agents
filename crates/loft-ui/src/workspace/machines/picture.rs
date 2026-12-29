// Changed for Aere Agents: new here.
//! What a machine looks like: a small drawing of an iMac, a laptop, a Mac mini, a penguin.

use gpui_kit::{Image, ImageFormat, IntoElement, Styled as _, img, px};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

/// The drawings' own size.
const WIDTH: f32 = 46.;
const HEIGHT: f32 = 40.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Look {
    Mac,
    MacBook,
    MacMini,
    MacStudio,
    MacPro,
    Linux,
    Phone,
}

/// Older versions of Aere only say "mac": its name may tell which.
fn look(kind: &str, name: &str) -> Look {
    match kind {
        "macBook" => return Look::MacBook,
        "macMini" => return Look::MacMini,
        "macStudio" => return Look::MacStudio,
        "macPro" => return Look::MacPro,
        "linux" => return Look::Linux,
        "phone" => return Look::Phone,
        "mac" => {}
        _ => return Look::Mac,
    }
    let name = name.to_lowercase();
    let joined: String = name.split_whitespace().collect();
    let has_mini = name
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == "mini");
    match () {
        _ if joined.contains("macbook") => Look::MacBook,
        _ if joined.contains("macmini") || has_mini => Look::MacMini,
        _ if joined.contains("macstudio") => Look::MacStudio,
        _ if joined.contains("macpro") => Look::MacPro,
        _ => Look::Mac,
    }
}

struct Colors {
    ink: &'static str,
    blue: &'static str,
    coral: &'static str,
    moss: &'static str,
    yellow: &'static str,
    field: &'static str,
    card: &'static str,
}

const LIGHT: Colors = Colors {
    ink: "#1E1D1B",
    blue: "#8DB2E8",
    coral: "#EC9576",
    moss: "#9DC7A4",
    yellow: "#F6E08F",
    field: "#E9E4D8",
    card: "#FFFDF8",
};
const DARK: Colors = Colors {
    ink: "#F0EEE8",
    blue: "#3E619C",
    coral: "#A4553C",
    moss: "#3E6B4A",
    yellow: "#6B5A1C",
    field: "#34322E",
    card: "#222220",
};

struct Pen<'a> {
    out: String,
    colors: &'a Colors,
}

impl Pen<'_> {
    fn body(&mut self, [x, y, width, height, round]: [f32; 5], fill: &str) {
        _ = write!(
            self.out,
            r#"<rect x="{x}" y="{y}" width="{width}" height="{height}" rx="{round}" fill="{fill}"/>"#
        );
    }

    fn shape(&mut self, d: &str, fill: &str) {
        _ = write!(self.out, r#"<path d="{d}" fill="{fill}"/>"#);
    }

    fn line(&mut self, d: &str) {
        self.shape(d, "none");
    }

    fn dots(&mut self, dots: &[(f32, f32, f32)]) {
        for (x, y, r) in dots {
            let ink = self.colors.ink;
            _ = write!(
                self.out,
                r#"<circle cx="{x}" cy="{y}" r="{r}" fill="{ink}" stroke="none"/>"#
            );
        }
    }
}

/// `width` is how wide it is shown: small ones get a stronger line.
fn drawing(look: Look, dark: bool, width: f32) -> String {
    let colors = if dark { &DARK } else { &LIGHT };
    let scale = width / WIDTH;
    let line = 1.7 * (0.72 / scale).max(1.);
    // Twice as many points as it is shown in, for sharp screens.
    let mut pen = Pen {
        out: format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {HEIGHT}" width="{}" height="{}"><g stroke="{}" stroke-width="{line:.2}" stroke-linecap="round" stroke-linejoin="round">"#,
            width * 2.,
            width * 2. * HEIGHT / WIDTH,
            colors.ink,
        ),
        colors,
    };
    match look {
        Look::Mac => {
            pen.body([5., 4., 36., 24., 3.], colors.blue);
            pen.line("M5 23H41M20 28L19 35H27L26 28M15 35.5H31");
        }
        Look::MacBook => {
            pen.shape(
                "M9 7H37A2 2 0 0 1 39 9V28H7V9A2 2 0 0 1 9 7Z",
                colors.coral,
            );
            pen.shape("M3 31.5H43L41.5 34.5H4.5Z", colors.card);
            pen.line("M19.5 31.5C20 32.7 26 32.7 26.5 31.5");
        }
        Look::MacMini => {
            pen.body([6., 12., 34., 17., 5.], colors.moss);
            pen.line("M6 24H40M11 29V31.5H35V29");
            pen.dots(&[(12., 20., 1.4), (34., 26.5, 0.9)]);
        }
        Look::MacStudio => {
            pen.body([7., 5., 32., 27., 5.], colors.yellow);
            pen.line("M7 26H39M12 32V34.5H34V32");
            pen.dots(&[(13., 21., 1.3), (18., 21., 1.3)]);
        }
        Look::MacPro => {
            pen.body([12., 4., 22., 29., 4.], colors.field);
            pen.line("M15 4V1.8H31V4M15 33V36M31 33V36");
            for y in [12., 18., 24.] {
                pen.dots(&[(18., y, 1.5), (23., y, 1.5), (28., y, 1.5)]);
            }
        }
        Look::Linux => {
            pen.shape(
                "M23 3.5C18 3.5 16 7 16 11.5C16 16.5 9.5 20.5 9.5 28C9.5 33 15.5 36 23 36C30.5 36 36.5 33 36.5 28C36.5 20.5 30 16.5 30 11.5C30 7 28 3.5 23 3.5Z",
                colors.field,
            );
            pen.shape(
                "M23 16C18 19 16 23 16.5 28C16.8 31 19.5 33 23 33C26.5 33 29.2 31 29.5 28C30 23 28 19 23 16Z",
                colors.card,
            );
            pen.shape("M19.8 13.3H26.2L23 16.8Z", colors.yellow);
            pen.dots(&[(20.3, 10., 1.3), (25.7, 10., 1.3)]);
        }
        Look::Phone => {
            pen.body([14., 3., 18., 33., 5.], colors.blue);
            pen.line("M20.5 7H25.5");
        }
    }
    pen.out + "</g></svg>"
}

/// `width` wide, and as high as the drawing is then.
pub(super) fn picture(kind: &str, name: &str, width: f32, dark: bool) -> impl IntoElement {
    type Made = HashMap<(Look, bool, u32), Arc<Image>>;
    static MADE: LazyLock<Mutex<Made>> = LazyLock::new(Mutex::default);
    let look = look(kind, name);
    let image = MADE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry((look, dark, width as u32))
        .or_insert_with(|| {
            let svg = drawing(look, dark, width).into_bytes();
            Arc::new(Image::from_bytes(ImageFormat::Svg, svg))
        })
        .clone();
    img(image)
        .flex_none()
        .w(px(width))
        .h(px(width * HEIGHT / WIDTH))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mac_that_says_no_more_is_known_by_its_name() {
        assert_eq!(look("mac", "Kim\u{2019}s MacBook Pro"), Look::MacBook);
        assert_eq!(look("mac", "Mac mini"), Look::MacMini);
        assert_eq!(look("mac", "the mini"), Look::MacMini);
        assert_eq!(look("mac", "Mac Studio"), Look::MacStudio);
        assert_eq!(look("mac", "Administration"), Look::Mac);
        // What it says itself counts more than its name.
        assert_eq!(look("linux", "Mac mini"), Look::Linux);
        assert_eq!(look("windows", "Mac mini"), Look::Mac);
    }

    #[test]
    fn a_small_one_has_a_stronger_line() {
        assert!(drawing(Look::Mac, false, 46.).contains(r#"stroke-width="1.70""#));
        assert!(drawing(Look::Mac, false, 24.).contains(r#"stroke-width="2.35""#));
    }
}
