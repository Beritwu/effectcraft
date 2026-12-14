//! Multi-frame contact sheets for harness evidence (D05-03).
//!
//! The layout conventions follow [`crates/automation/src/sheet.rs`](https://github.com) — cells
//! tiled edge to edge in a near-square grid, at most [`MAX_CELLS`] cells, no side over
//! [`MAX_SIDE`] pixels, each cell labelled with its comp time in the top-left corner using the
//! effects crate's stroke font (no font file) — but this is the harness's **own** implementation:
//! `crates/harness` does not depend on `crates/automation` (D05-03 keeps the SDK evidence path
//! independent of the automation entry, and the sheet is rendered from the session's own pixels).
//!
//! A [`Sheet`] is composed cell by cell with [`Sheet::place`]; the caller renders the frames
//! (through the `Session`'s renderer — see [`crate::evidence::EvidenceCollector::contact_sheet`])
//! and tiles them here.

use effectcraft_effects::glyph_strokes;
use image::{Rgba, RgbaImage};

/// Most frames one sheet holds (the automation sheet's bound: a sheet stays a small, reviewable
/// image, not a video).
pub const MAX_CELLS: usize = 64;
/// The longest sheet side in pixels (under 8000: a full-size sheet stays well below 225 MiB of
/// RGBA8).
pub const MAX_SIDE: u32 = 7680;
/// The default longest side of one cell, in pixels.
pub const CELL_SIDE: u32 = 320;

/// Glyph grid units (the glyphs are 4 wide and 6 tall) per character and around the text.
const ADVANCE: f64 = 6.0;
const PAD: f64 = 1.5;
/// Opacity of the dark box behind the label text.
const BOX_ALPHA: f32 = 0.6;

/// Why a sheet could not be composed. Every variant is a refusal the caller reports; nothing
/// here panics or clamps silently.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SheetError {
    /// A sheet holds between 1 and [`MAX_CELLS`] cells.
    #[error("a contact sheet holds between 1 and {MAX_CELLS} cells; {count} requested")]
    TooManyCells { count: usize },
    /// Every cell has a non-zero size.
    #[error("a contact sheet cell must have a non-zero size")]
    ZeroCell,
    /// No sheet side exceeds [`MAX_SIDE`] pixels.
    #[error("a contact sheet side must stay under {MAX_SIDE} px; {side} requested")]
    SideTooLarge { side: u64 },
    /// The PNG encoder failed (an I/O-free failure here means an inconsistent buffer).
    #[error("contact sheet encoding: {0}")]
    Encode(String),
}

/// The grid a sheet tiles: `columns × rows` cells of `cell_width × cell_height`, for
/// `width × height` pixels total.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub columns: u32,
    pub rows: u32,
    pub cell_width: u32,
    pub cell_height: u32,
    pub width: u32,
    pub height: u32,
}

impl Layout {
    /// The layout for `count` cells of `cell` pixels, `columns` columns (clamped to `1..=count`;
    /// `None` picks the near-square grid). Refuses empty, oversized or zero-cell sheets.
    pub fn new(count: usize, columns: Option<u32>, cell: (u32, u32)) -> Result<Layout, SheetError> {
        if count == 0 || count > MAX_CELLS {
            return Err(SheetError::TooManyCells { count });
        }
        let (cell_width, cell_height) = cell;
        if cell_width == 0 || cell_height == 0 {
            return Err(SheetError::ZeroCell);
        }
        let columns = columns.map_or(near_square(count), |c| c.max(1)).min(count as u32);
        let rows = count.div_ceil(columns as usize) as u32;
        let width = columns as u64 * u64::from(cell_width);
        let height = rows as u64 * u64::from(cell_height);
        if width > u64::from(MAX_SIDE) || height > u64::from(MAX_SIDE) {
            return Err(SheetError::SideTooLarge { side: width.max(height) });
        }
        Ok(Layout { columns, rows, cell_width, cell_height, width: width as u32, height: height as u32 })
    }

    /// The top-left pixel of the cell at `index` (row-major).
    pub fn origin(&self, index: u32) -> (u32, u32) {
        (index % self.columns * self.cell_width, index / self.columns * self.cell_height)
    }
}

/// The fewest columns whose square still covers `count` cells (the near-square default).
fn near_square(count: usize) -> u32 {
    (1..=count).find(|c| c.saturating_mul(*c) >= count).map_or(1, |c| c as u32)
}

/// A composed contact sheet: a grid of cells, each holding one rendered frame and optionally its
/// time label.
pub struct Sheet {
    layout: Layout,
    image: RgbaImage,
    labels: bool,
}

impl Sheet {
    /// A sheet over `layout`, filled with `transparent` black or opaque black, labelling cells
    /// when `labels`.
    pub fn new(layout: Layout, transparent: bool, labels: bool) -> Sheet {
        let fill = if transparent { Rgba([0, 0, 0, 0]) } else { Rgba([0, 0, 0, 255]) };
        Sheet { layout, image: RgbaImage::from_pixel(layout.width, layout.height, fill), labels }
    }

    /// The grid this sheet tiles.
    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// Place `frame` in the cell at `index`, cropped to the cell, labelled with `time` (seconds)
    /// when labelling is on. An index past the grid is ignored — a caller bug must not panic the
    /// evidence path.
    pub fn place(&mut self, index: usize, frame: &RgbaImage, time: f64) {
        if index >= self.layout.columns as usize * self.layout.rows as usize {
            return;
        }
        let (x, y) = self.layout.origin(index as u32);
        let (fw, fh) = frame.dimensions();
        let w = fw.min(self.layout.cell_width);
        let h = fh.min(self.layout.cell_height);
        let cell = image::imageops::crop_imm(frame, 0, 0, w, h);
        image::imageops::replace(&mut self.image, &*cell, i64::from(x), i64::from(y));
        if self.labels {
            draw_label(&mut self.image, (x, y, w, h), &label(time));
        }
    }

    /// The composed pixels.
    pub fn into_image(self) -> RgbaImage {
        self.image
    }
}

/// A cell's label: its time in seconds with at most three decimals (`0.25`, `1`, `-0.5`).
pub fn label(time: f64) -> String {
    let fixed = format!("{time:.3}");
    let short = fixed.trim_end_matches('0').trim_end_matches('.');
    if short == "-0" { "0".to_string() } else { short.to_string() }
}

/// Encode a sheet as PNG (fast compression, RGBA8).
pub fn encode_png(img: &RgbaImage) -> Result<Vec<u8>, SheetError> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::{ExtendedColorType, ImageEncoder};
    let (w, h) = img.dimensions();
    let mut out = Vec::new();
    let enc = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive);
    let raw = img.clone().into_raw();
    enc.write_image(&raw, w, h, ExtendedColorType::Rgba8).map_err(|e| SheetError::Encode(e.to_string()))?;
    Ok(out)
}

/// Draw `text` in light strokes on a dark box in the top-left corner of the cell `(x, y, w, h)`.
/// The text is 8% of the cell's height (7 to 48 px), narrowed to fit the cell's width; a cell too
/// small to read it in is left as it is.
fn draw_label(img: &mut RgbaImage, (x, y, w, h): (u32, u32, u32, u32), text: &str) {
    let n = text.chars().count() as f64;
    if n == 0.0 {
        return;
    }
    let (box_units_w, box_units_h) = (n * ADVANCE - 2.0 + 2.0 * PAD, 6.0 + 2.0 * PAD);
    let unit = ((f64::from(h) * 0.08).clamp(7.0, 48.0) / 6.0).min(f64::from(w) / box_units_w);
    if unit * 6.0 < 5.0 || unit * box_units_h > f64::from(h) * 0.5 {
        return;
    }
    let radius = (unit * 0.5).max(0.6);
    let segments = text_segments(text, [f64::from(x) + PAD * unit, f64::from(y) + PAD * unit], unit);
    let box_w = (box_units_w * unit).ceil().clamp(0.0, f64::from(w)) as u32;
    let box_h = (box_units_h * unit).ceil().clamp(0.0, f64::from(h)) as u32;
    for py in y..y.saturating_add(box_h) {
        for px in x..x.saturating_add(box_w) {
            let Some(pixel) = img.get_pixel_mut_checked(px, py) else { continue };
            over(pixel, [0.0; 3], BOX_ALPHA);
            let centre = [f64::from(px) + 0.5, f64::from(py) + 0.5];
            let d = segments.iter().map(|s| distance(centre, *s)).fold(f64::INFINITY, f64::min);
            let ink = (radius + 0.5 - d).clamp(0.0, 1.0) as f32;
            if ink > 0.0 {
                over(pixel, [1.0; 3], ink);
            }
        }
    }
}

/// The strokes of `text` as segments in pixels, glyph grid origin of the first character at
/// `origin`, `unit` pixels per grid unit. A single-point stroke (a dot) is a zero-length segment.
fn text_segments(text: &str, origin: [f64; 2], unit: f64) -> Vec<([f64; 2], [f64; 2])> {
    let mut out = Vec::new();
    for (i, c) in text.chars().enumerate() {
        let left = origin[0] + i as f64 * ADVANCE * unit;
        for stroke in glyph_strokes(c) {
            let points: Vec<[f64; 2]> = stroke.iter().map(|p| [left + p[0] * unit, origin[1] + p[1] * unit]).collect();
            match points.as_slice() {
                [only] => out.push((*only, *only)),
                _ => out.extend(points.iter().zip(points.iter().skip(1)).map(|(a, b)| (*a, *b))),
            }
        }
    }
    out
}

/// Distance from `p` to the segment `(a, b)`.
fn distance(p: [f64; 2], (a, b): ([f64; 2], [f64; 2])) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    (a[0] + t * dx - p[0]).hypot(a[1] + t * dy - p[1])
}

/// Straight-alpha "over": `rgb` (0..1) at opacity `alpha` onto `pixel`.
fn over(pixel: &mut Rgba<u8>, rgb: [f32; 3], alpha: f32) {
    let [r, g, b, a] = pixel.0;
    let below = f32::from(a) / 255.0;
    let out = alpha + below * (1.0 - alpha);
    if out <= 0.0 {
        return;
    }
    let mix = |src: f32, dst: u8| to_u8((src * alpha + f32::from(dst) / 255.0 * below * (1.0 - alpha)) / out);
    pixel.0 = [mix(rgb[0], r), mix(rgb[1], g), mix(rgb[2], b), to_u8(out)];
}

fn to_u8(v: f32) -> u8 {
    (v * 255.0).round().clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_are_near_square_and_refuse_impossible_sheets() {
        let layout = Layout::new(12, None, (100, 50)).expect("12 cells of 100x50 fit");
        assert_eq!(layout.columns, 4, "the near-square grid of 12 is 4x3");
        assert_eq!(layout.rows, 3);
        assert_eq!((layout.width, layout.height), (400, 150));
        assert_eq!(layout.origin(5), (100, 50), "row-major, cell 5 sits at row 1 column 1");

        assert_eq!(Layout::new(1, None, (320, 320)).expect("one cell").columns, 1);
        assert_eq!(Layout::new(64, Some(8), (10, 10)).expect("8 columns").rows, 8);
        assert!(matches!(Layout::new(0, None, (10, 10)), Err(SheetError::TooManyCells { count: 0 })));
        assert!(matches!(Layout::new(MAX_CELLS + 1, None, (10, 10)), Err(SheetError::TooManyCells { .. })));
        assert!(matches!(Layout::new(4, None, (0, 10)), Err(SheetError::ZeroCell)));
        // MAX_SIDE bounds: 25 columns of 320 px exceed 7680.
        assert!(matches!(Layout::new(MAX_CELLS, Some(25), (320, 320)), Err(SheetError::SideTooLarge { .. })));
    }

    #[test]
    fn labels_format_seconds_and_collapse_minus_zero() {
        assert_eq!(label(0.0), "0");
        assert_eq!(label(0.25), "0.25");
        assert_eq!(label(1.0), "1");
        assert_eq!(label(-0.5), "-0.5");
        assert_eq!(label(-0.0), "0", "a negative zero second is written as 0");
    }

    #[test]
    fn placing_crops_to_the_cell_and_labels_the_corner() {
        let layout = Layout::new(2, Some(2), (64, 64)).expect("two 64px cells");
        let mut sheet = Sheet::new(layout, false, true);
        let frame = RgbaImage::from_pixel(64, 64, Rgba([200, 100, 50, 255]));
        sheet.place(0, &frame, 1.5);
        sheet.place(1, &frame, 0.0);
        // An out-of-range index is ignored, not a panic.
        sheet.place(9, &frame, 0.0);
        let img = sheet.into_image();
        assert_eq!(img.dimensions(), (128, 64));
        // The cell body keeps the frame colour; the label box darkens the top-left corner.
        let body = img.get_pixel(60, 60);
        assert_eq!(body.0, [200, 100, 50, 255]);
        let corner = img.get_pixel(0, 0);
        assert!(corner.0[0] < 200, "the label box darkens the corner: {corner:?}");
    }

    #[test]
    fn a_cell_too_small_for_a_label_is_left_alone() {
        let layout = Layout::new(1, Some(1), (4, 4)).expect("a 4x4 cell");
        let mut sheet = Sheet::new(layout, false, true);
        let frame = RgbaImage::from_pixel(4, 4, Rgba([10, 20, 30, 255]));
        sheet.place(0, &frame, 2.0);
        let img = sheet.into_image();
        // 8% of 4 px is below the 7 px floor: no label is drawn, the cell is untouched.
        assert_eq!(img.get_pixel(0, 0).0, [10, 20, 30, 255]);
    }
}
