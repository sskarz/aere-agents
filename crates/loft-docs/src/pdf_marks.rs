// Added for Aere Agents.
//! Draws numbered pins and highlight outlines onto a rendered PDF page pixmap.

use anyhow::Context as _;

use crate::pdf::Pin;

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

pub(crate) fn mark_and_encode(
    mut pixmap: hayro::vello_cpu::Pixmap,
    pins: &[Pin],
) -> anyhow::Result<Vec<u8>> {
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
