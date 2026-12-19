//! CPU-only image comparison and contact sheet composition.
//!
//! Everything here is pure in-process computation using the `image` crate
//! (PNG and JPEG only); no external tools or processes run at runtime.
//! Images are handled as straight-alpha RGBA8. Variant comparisons require
//! identical dimensions and never resize either image. Reference alignment
//! resamples only the reference, with a uniform scale and pixel translation,
//! onto the render's pixel grid.

use std::fmt;
use std::fs;
use std::path::Path;

use image::imageops::{self, FilterType};
use image::{ImageFormat, Rgba, RgbaImage};

const MAX_IMAGE_DIMENSION: u32 = 8192;
const MAX_IMAGE_PIXELS: u64 = 64 * 1024 * 1024;
const MAX_SHEET_DIMENSION: u32 = 32768;
const MAX_SHEET_PIXELS: u64 = 128 * 1024 * 1024;

const SHEET_MARGIN: u32 = 12;
const SHEET_GAP: u32 = 12;
const HEADER_HEIGHT: u32 = 26;
const LABEL_PAD_X: u32 = 6;
const LABEL_PAD_Y: u32 = 6;
const LABEL_SCALE: u32 = 2;
const CHECKER_SQUARE: u32 = 8;
const SHEET_BACKGROUND: Rgba<u8> = Rgba([18, 18, 18, 255]);
const HEADER_BACKGROUND: Rgba<u8> = Rgba([28, 28, 28, 255]);
const LABEL_COLOR: Rgba<u8> = Rgba([240, 240, 240, 255]);
const CHECKER_LIGHT: Rgba<u8> = Rgba([54, 54, 54, 255]);
const CHECKER_DARK: Rgba<u8> = Rgba([40, 40, 40, 255]);

#[derive(Debug)]
pub enum Error {
    InvalidInput(String),
    Io(String),
    Decode(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(message) | Self::Io(message) | Self::Decode(message) => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for Error {}

/// Reference alignment in output pixels.
///
/// `scale` is a uniform factor applied about the reference's center. `offset`
/// is applied afterwards: positive x moves right and positive y moves down.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Alignment {
    pub scale: f64,
    pub offset: [i32; 2],
}

impl Default for Alignment {
    fn default() -> Self {
        Self {
            scale: 1.0,
            offset: [0, 0],
        }
    }
}

/// Difference summary computed from the opaque difference image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiffStats {
    /// Pixels with at least one nonzero difference channel.
    pub changed_pixels: u64,
    pub total_pixels: u64,
    /// Largest single-channel delta in the difference image.
    pub max_channel_delta: u8,
    /// Mean delta across all RGB difference channels on the 0..=255 scale.
    pub mean_channel_delta: f64,
}

/// Comparison artifacts sharing one pixel grid.
#[derive(Debug, Clone)]
pub struct Comparison {
    /// Base image on the left, reference or second variant on the right.
    pub side_by_side: RgbaImage,
    /// Base with the foreground composited over it at the requested opacity.
    pub overlay: RgbaImage,
    /// Opaque RGB absolute difference. Each channel is the absolute
    /// premultiplied-RGB delta raised to at least the absolute alpha delta, so
    /// hidden RGB never leaks and coverage changes stay visible.
    pub difference: RgbaImage,
    pub stats: DiffStats,
}

/// A labeled image for [`contact_sheet`].
#[derive(Debug, Clone, Copy)]
pub struct Tile<'a> {
    pub label: &'a str,
    pub image: &'a RgbaImage,
}

/// Compare two renders from the same camera and framing.
///
/// Both images must have identical dimensions; neither is rescaled or
/// translated. `left` is the overlay base and `right` is composited over it.
/// `opacity` affects only `overlay`; `difference` and `stats` compare the
/// unblended images at full strength.
pub fn compare_variants(
    left: &RgbaImage,
    right: &RgbaImage,
    opacity: f64,
) -> Result<Comparison, Error> {
    validate_opacity(opacity)?;
    validate_image("left variant", left)?;
    validate_image("right variant", right)?;
    if left.dimensions() != right.dimensions() {
        return Err(Error::InvalidInput(format!(
            "variant images must have identical dimensions for equal-scale comparison; got {}x{} and {}x{}",
            left.width(),
            left.height(),
            right.width(),
            right.height()
        )));
    }
    compose(left, right, opacity)
}

/// Compare a render with a local reference image.
///
/// Only the reference is transformed: it is scaled uniformly about its center
/// with premultiplied-alpha bilinear resampling, centered on the render
/// canvas, translated by `alignment.offset`, and cropped to the render canvas.
/// The render is never resampled. Aspect-ratio differences are preserved
/// rather than stretched. `opacity` affects only `overlay`.
pub fn compare_reference(
    render: &RgbaImage,
    reference: &RgbaImage,
    alignment: Alignment,
    opacity: f64,
) -> Result<Comparison, Error> {
    validate_opacity(opacity)?;
    validate_image("render", render)?;
    validate_image("reference", reference)?;
    if !alignment.scale.is_finite() || alignment.scale <= 0.0 {
        return Err(Error::InvalidInput(format!(
            "alignment scale must be a finite positive number; got {}",
            alignment.scale
        )));
    }

    let raw_width = (reference.width() as f64 * alignment.scale).round();
    let raw_height = (reference.height() as f64 * alignment.scale).round();
    if !raw_width.is_finite() || !raw_height.is_finite() {
        return Err(Error::InvalidInput(format!(
            "alignment scale {} produces a non-finite reference size",
            alignment.scale
        )));
    }
    if raw_width > MAX_IMAGE_DIMENSION as f64 || raw_height > MAX_IMAGE_DIMENSION as f64 {
        return Err(Error::InvalidInput(format!(
            "scaled reference {:.0}x{:.0} exceeds the {MAX_IMAGE_DIMENSION} px dimension limit",
            raw_width, raw_height
        )));
    }
    let scaled_width = raw_width.max(1.0) as u32;
    let scaled_height = raw_height.max(1.0) as u32;
    check_dimensions(
        "scaled reference",
        scaled_width,
        scaled_height,
        MAX_IMAGE_DIMENSION,
        MAX_IMAGE_PIXELS,
    )?;

    let scaled = if scaled_width == reference.width() && scaled_height == reference.height() {
        reference.clone()
    } else {
        resize_premultiplied(reference, scaled_width, scaled_height)
    };

    let x0 =
        (render.width() as i64 - scaled_width as i64).div_euclid(2) + alignment.offset[0] as i64;
    let y0 =
        (render.height() as i64 - scaled_height as i64).div_euclid(2) + alignment.offset[1] as i64;
    let aligned = place_on_canvas(&scaled, render.width(), render.height(), x0, y0);
    compose(render, &aligned, opacity)
}

/// Compose labeled tiles into a contact sheet.
///
/// Cells are sized to the largest tile and all images are drawn at native
/// pixel scale, top-left aligned, over a checkerboard that makes transparency
/// visible. Labels use the built-in 5x7 font; non-ASCII characters render as
/// `?` and text is clipped to its cell.
pub fn contact_sheet(tiles: &[Tile<'_>], columns: usize) -> Result<RgbaImage, Error> {
    if tiles.is_empty() {
        return Err(Error::InvalidInput(
            "contact sheet requires at least one tile".into(),
        ));
    }
    if columns == 0 || columns > tiles.len() {
        return Err(Error::InvalidInput(format!(
            "contact sheet columns must be between 1 and {}; got {columns}",
            tiles.len()
        )));
    }

    let mut cell_width = 0u32;
    let mut cell_height = 0u32;
    for tile in tiles {
        validate_image("contact sheet tile", tile.image)?;
        cell_width = cell_width.max(tile.image.width());
        cell_height = cell_height.max(tile.image.height());
    }

    let rows = tiles.len().div_ceil(columns);
    let columns_u32 = columns as u32;
    let rows_u32 = rows as u32;
    let gap = SHEET_GAP as u64;
    let margin = SHEET_MARGIN as u64;
    let total_width =
        2 * margin + columns_u32 as u64 * cell_width as u64 + (columns_u32 as u64 - 1) * gap;
    let tile_height = HEADER_HEIGHT as u64 + cell_height as u64;
    let total_height = 2 * margin + rows_u32 as u64 * tile_height + (rows_u32 as u64 - 1) * gap;
    if total_width > MAX_SHEET_DIMENSION as u64 || total_height > MAX_SHEET_DIMENSION as u64 {
        return Err(Error::InvalidInput(format!(
            "contact sheet {}x{} exceeds the {MAX_SHEET_DIMENSION} px dimension limit",
            total_width, total_height
        )));
    }
    let width = total_width as u32;
    let height = total_height as u32;
    check_dimensions(
        "contact sheet",
        width,
        height,
        MAX_SHEET_DIMENSION,
        MAX_SHEET_PIXELS,
    )?;

    let mut sheet = RgbaImage::from_pixel(width, height, SHEET_BACKGROUND);
    for (index, tile) in tiles.iter().enumerate() {
        let column = (index % columns) as u32;
        let row = (index / columns) as u32;
        let x = SHEET_MARGIN + column * (cell_width + SHEET_GAP);
        let y = SHEET_MARGIN + row * (tile_height as u32 + SHEET_GAP);
        fill_rect(
            &mut sheet,
            x,
            y,
            cell_width,
            HEADER_HEIGHT,
            HEADER_BACKGROUND,
        );
        if cell_width > 2 * LABEL_PAD_X {
            draw_label(
                &mut sheet,
                tile.label,
                x + LABEL_PAD_X,
                y + LABEL_PAD_Y,
                cell_width - 2 * LABEL_PAD_X,
            );
        }
        draw_tile_cell(
            &mut sheet,
            tile.image,
            x,
            y + HEADER_HEIGHT,
            cell_width,
            cell_height,
        );
    }
    Ok(sheet)
}

/// Decode a PNG or JPEG file into straight-alpha RGBA8.
pub fn load(path: &Path) -> Result<RgbaImage, Error> {
    let bytes = fs::read(path)
        .map_err(|err| Error::Io(format!("could not read {}: {err}", path.display())))?;
    let format = image::guess_format(&bytes)
        .map_err(|err| Error::Decode(format!("could not identify {}: {err}", path.display())))?;
    if format != ImageFormat::Png && format != ImageFormat::Jpeg {
        return Err(Error::InvalidInput(format!(
            "unsupported image format {format:?} in {}: only PNG and JPEG are accepted",
            path.display()
        )));
    }
    let reader = image::ImageReader::with_format(std::io::Cursor::new(&bytes), format);
    let (width, height) = reader.into_dimensions().map_err(|err| {
        Error::Decode(format!(
            "could not read image header from {}: {err}",
            path.display()
        ))
    })?;
    check_dimensions(
        "image",
        width,
        height,
        MAX_IMAGE_DIMENSION,
        MAX_IMAGE_PIXELS,
    )?;
    let decoded = image::load_from_memory_with_format(&bytes, format)
        .map_err(|err| Error::Decode(format!("could not decode {}: {err}", path.display())))?;
    Ok(decoded.to_rgba8())
}

/// Encode an RGBA image as PNG at `path`.
pub fn save_png(path: &Path, image: &RgbaImage) -> Result<(), Error> {
    check_dimensions(
        "output image",
        image.width(),
        image.height(),
        MAX_SHEET_DIMENSION,
        MAX_SHEET_PIXELS,
    )?;
    image
        .save_with_format(path, ImageFormat::Png)
        .map_err(|err| Error::Io(format!("could not write PNG {}: {err}", path.display())))
}

fn validate_opacity(opacity: f64) -> Result<(), Error> {
    if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
        return Err(Error::InvalidInput(format!(
            "opacity must be a finite number in 0..=1; got {opacity}"
        )));
    }
    Ok(())
}

fn check_dimensions(
    label: &str,
    width: u32,
    height: u32,
    max_dimension: u32,
    max_pixels: u64,
) -> Result<(), Error> {
    if width == 0 || height == 0 {
        return Err(Error::InvalidInput(format!(
            "{label} must not be empty; got {width}x{height}"
        )));
    }
    if width > max_dimension || height > max_dimension {
        return Err(Error::InvalidInput(format!(
            "{label} {width}x{height} exceeds the {max_dimension} px dimension limit"
        )));
    }
    let pixels = width as u64 * height as u64;
    if pixels > max_pixels {
        return Err(Error::InvalidInput(format!(
            "{label} {width}x{height} exceeds the {max_pixels} pixel limit"
        )));
    }
    Ok(())
}

fn validate_image(label: &str, image: &RgbaImage) -> Result<(), Error> {
    check_dimensions(
        label,
        image.width(),
        image.height(),
        MAX_IMAGE_DIMENSION,
        MAX_IMAGE_PIXELS,
    )
}

fn compose(base: &RgbaImage, foreground: &RgbaImage, opacity: f64) -> Result<Comparison, Error> {
    let (width, height) = base.dimensions();
    debug_assert_eq!(base.dimensions(), foreground.dimensions());
    let side_width = width
        .checked_mul(2)
        .ok_or_else(|| Error::InvalidInput("side-by-side width overflow".into()))?;
    check_dimensions(
        "side-by-side output",
        side_width,
        height,
        MAX_IMAGE_DIMENSION * 2,
        MAX_SHEET_PIXELS,
    )?;

    let pixel_count = width as usize * height as usize;
    let base_raw = base.as_raw();
    let foreground_raw = foreground.as_raw();
    let mut side_raw = vec![0u8; pixel_count * 8];
    let mut overlay_raw = vec![0u8; pixel_count * 4];
    let mut difference_raw = vec![0u8; pixel_count * 4];

    let mut changed_pixels = 0u64;
    let mut max_channel_delta = 0u8;
    let mut channel_delta_sum = 0u64;

    for index in 0..pixel_count {
        let offset = index * 4;
        let base_pixel = [
            base_raw[offset],
            base_raw[offset + 1],
            base_raw[offset + 2],
            base_raw[offset + 3],
        ];
        let foreground_pixel = [
            foreground_raw[offset],
            foreground_raw[offset + 1],
            foreground_raw[offset + 2],
            foreground_raw[offset + 3],
        ];

        let row = index / width as usize;
        let column = index % width as usize;
        let row_offset = row * (width as usize * 8);
        let left_offset = row_offset + column * 4;
        let right_offset = left_offset + width as usize * 4;
        side_raw[left_offset..left_offset + 4].copy_from_slice(&base_pixel);
        side_raw[right_offset..right_offset + 4].copy_from_slice(&foreground_pixel);

        let blended = blend_over(base_pixel, foreground_pixel, opacity);
        overlay_raw[offset..offset + 4].copy_from_slice(&blended);

        let difference = pixel_difference(base_pixel, foreground_pixel);
        difference_raw[offset] = difference[0];
        difference_raw[offset + 1] = difference[1];
        difference_raw[offset + 2] = difference[2];
        difference_raw[offset + 3] = 255;
        if difference != [0, 0, 0] {
            changed_pixels += 1;
        }
        for channel in difference {
            max_channel_delta = max_channel_delta.max(channel);
            channel_delta_sum += channel as u64;
        }
    }

    let side_by_side = RgbaImage::from_raw(side_width, height, side_raw)
        .ok_or_else(|| Error::InvalidInput("side-by-side buffer size mismatch".into()))?;
    let overlay = RgbaImage::from_raw(width, height, overlay_raw)
        .ok_or_else(|| Error::InvalidInput("overlay buffer size mismatch".into()))?;
    let difference = RgbaImage::from_raw(width, height, difference_raw)
        .ok_or_else(|| Error::InvalidInput("difference buffer size mismatch".into()))?;
    let stats = DiffStats {
        changed_pixels,
        total_pixels: pixel_count as u64,
        max_channel_delta,
        mean_channel_delta: channel_delta_sum as f64 / (pixel_count as f64 * 3.0),
    };
    Ok(Comparison {
        side_by_side,
        overlay,
        difference,
        stats,
    })
}

fn resize_premultiplied(source: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let mut premultiplied = source.clone();
    for pixel in premultiplied.pixels_mut() {
        let alpha = pixel[3] as u16;
        pixel[0] = premultiply_channel(pixel[0], alpha);
        pixel[1] = premultiply_channel(pixel[1], alpha);
        pixel[2] = premultiply_channel(pixel[2], alpha);
    }
    let mut resized = imageops::resize(&premultiplied, width, height, FilterType::Triangle);
    for pixel in resized.pixels_mut() {
        let alpha = pixel[3] as u16;
        if alpha == 0 {
            pixel[0] = 0;
            pixel[1] = 0;
            pixel[2] = 0;
        } else {
            pixel[0] = unpremultiply_channel(pixel[0], alpha);
            pixel[1] = unpremultiply_channel(pixel[1], alpha);
            pixel[2] = unpremultiply_channel(pixel[2], alpha);
        }
    }
    resized
}

fn place_on_canvas(
    source: &RgbaImage,
    canvas_width: u32,
    canvas_height: u32,
    x0: i64,
    y0: i64,
) -> RgbaImage {
    let mut canvas = RgbaImage::new(canvas_width, canvas_height);
    let x_start = x0.max(0);
    let y_start = y0.max(0);
    let x_end = (x0 + source.width() as i64).min(canvas_width as i64);
    let y_end = (y0 + source.height() as i64).min(canvas_height as i64);
    if x_start >= x_end || y_start >= y_end {
        return canvas;
    }
    for y in y_start..y_end {
        let source_y = (y - y0) as u32;
        for x in x_start..x_end {
            let source_x = (x - x0) as u32;
            canvas.put_pixel(x as u32, y as u32, *source.get_pixel(source_x, source_y));
        }
    }
    canvas
}

fn blend_over(base: [u8; 4], foreground: [u8; 4], opacity: f64) -> [u8; 4] {
    if opacity == 0.0 {
        return base;
    }
    let source_alpha = (foreground[3] as f64 / 255.0) * opacity;
    if source_alpha <= 0.0 {
        return base;
    }
    if source_alpha >= 1.0 {
        return [foreground[0], foreground[1], foreground[2], 255];
    }
    let base_alpha = base[3] as f64 / 255.0;
    let out_alpha = source_alpha + base_alpha * (1.0 - source_alpha);
    if out_alpha <= 0.0 {
        return [0, 0, 0, 0];
    }
    let channel = |foreground_channel: u8, base_channel: u8| -> u8 {
        let value = (foreground_channel as f64 * source_alpha
            + base_channel as f64 * base_alpha * (1.0 - source_alpha))
            / out_alpha;
        value.round().clamp(0.0, 255.0) as u8
    };
    [
        channel(foreground[0], base[0]),
        channel(foreground[1], base[1]),
        channel(foreground[2], base[2]),
        (out_alpha * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

fn pixel_difference(a: [u8; 4], b: [u8; 4]) -> [u8; 3] {
    let alpha_delta = a[3].abs_diff(b[3]) as u16;
    let channel = |index: usize| -> u8 {
        let delta = premultiplied_value(a[index], a[3])
            .abs_diff(premultiplied_value(b[index], b[3]))
            .max(alpha_delta);
        delta as u8
    };
    [channel(0), channel(1), channel(2)]
}

fn premultiplied_value(channel: u8, alpha: u8) -> u16 {
    (channel as u16 * alpha as u16 + 127) / 255
}

fn premultiply_channel(channel: u8, alpha: u16) -> u8 {
    ((channel as u16 * alpha + 127) / 255) as u8
}

fn unpremultiply_channel(channel: u8, alpha: u16) -> u8 {
    (((channel as u16 * 255 + alpha / 2) / alpha).min(255)) as u8
}

fn fill_rect(image: &mut RgbaImage, x: u32, y: u32, width: u32, height: u32, color: Rgba<u8>) {
    let x_end = x.saturating_add(width).min(image.width());
    let y_end = y.saturating_add(height).min(image.height());
    for py in y..y_end {
        for px in x..x_end {
            image.put_pixel(px, py, color);
        }
    }
}

fn draw_tile_cell(
    sheet: &mut RgbaImage,
    tile: &RgbaImage,
    x: u32,
    y: u32,
    cell_width: u32,
    cell_height: u32,
) {
    let mut cy = 0u32;
    let mut row = 0u32;
    while cy < cell_height {
        let mut cx = 0u32;
        let mut column = 0u32;
        while cx < cell_width {
            let color = if (row + column) & 1 == 0 {
                CHECKER_DARK
            } else {
                CHECKER_LIGHT
            };
            fill_rect(
                sheet,
                x + cx,
                y + cy,
                (cell_width - cx).min(CHECKER_SQUARE),
                (cell_height - cy).min(CHECKER_SQUARE),
                color,
            );
            cx += CHECKER_SQUARE;
            column += 1;
        }
        cy += CHECKER_SQUARE;
        row += 1;
    }
    for (px, py, pixel) in tile.enumerate_pixels() {
        let destination = sheet.get_pixel_mut(x + px, y + py);
        let blended = blend_over(destination.0, pixel.0, 1.0);
        *destination = Rgba(blended);
    }
}

fn draw_label(image: &mut RgbaImage, label: &str, x: u32, y: u32, max_width: u32) {
    let clip_x = x.saturating_add(max_width).min(image.width());
    let clip_y = y.saturating_add(7 * LABEL_SCALE).min(image.height());
    let advance = 6 * LABEL_SCALE;
    let mut cursor = x;
    for ch in label.chars() {
        if cursor >= clip_x {
            break;
        }
        let glyph = glyph(ch);
        for (column, bits) in glyph.iter().enumerate() {
            for row in 0..7u32 {
                if bits & (1 << row) == 0 {
                    continue;
                }
                let pixel_x = cursor + column as u32 * LABEL_SCALE;
                let pixel_y = y + row * LABEL_SCALE;
                for dy in 0..LABEL_SCALE {
                    for dx in 0..LABEL_SCALE {
                        let px = pixel_x + dx;
                        let py = pixel_y + dy;
                        if px < clip_x && py < clip_y {
                            image.put_pixel(px, py, LABEL_COLOR);
                        }
                    }
                }
            }
        }
        cursor = cursor.saturating_add(advance);
    }
}

fn glyph(ch: char) -> [u8; 5] {
    let code = ch as u32;
    let index = if (0x20..=0x7e).contains(&code) {
        (code - 0x20) as usize
    } else {
        (b'?' as u32 - 0x20) as usize
    };
    FONT_5X7[index]
}

// 5x7 bitmap font for ASCII 0x20..=0x7E; five column bytes per glyph,
// bit 0 is the top row and bit 6 the bottom row.
const FONT_5X7: [[u8; 5]; 95] = [
    [0x00, 0x00, 0x00, 0x00, 0x00],
    [0x00, 0x00, 0x5F, 0x00, 0x00],
    [0x00, 0x07, 0x00, 0x07, 0x00],
    [0x14, 0x7F, 0x14, 0x7F, 0x14],
    [0x24, 0x2A, 0x7F, 0x2A, 0x12],
    [0x23, 0x13, 0x08, 0x64, 0x62],
    [0x36, 0x49, 0x55, 0x22, 0x50],
    [0x00, 0x05, 0x03, 0x00, 0x00],
    [0x00, 0x1C, 0x22, 0x41, 0x00],
    [0x00, 0x41, 0x22, 0x1C, 0x00],
    [0x14, 0x08, 0x3E, 0x08, 0x14],
    [0x08, 0x08, 0x3E, 0x08, 0x08],
    [0x00, 0x50, 0x30, 0x00, 0x00],
    [0x08, 0x08, 0x08, 0x08, 0x08],
    [0x00, 0x60, 0x60, 0x00, 0x00],
    [0x20, 0x10, 0x08, 0x04, 0x02],
    [0x3E, 0x51, 0x49, 0x45, 0x3E],
    [0x00, 0x42, 0x7F, 0x40, 0x00],
    [0x42, 0x61, 0x51, 0x49, 0x46],
    [0x21, 0x41, 0x45, 0x4B, 0x31],
    [0x18, 0x14, 0x12, 0x7F, 0x10],
    [0x27, 0x45, 0x45, 0x45, 0x39],
    [0x3C, 0x4A, 0x49, 0x49, 0x30],
    [0x01, 0x71, 0x09, 0x05, 0x03],
    [0x36, 0x49, 0x49, 0x49, 0x36],
    [0x06, 0x49, 0x49, 0x29, 0x1E],
    [0x00, 0x36, 0x36, 0x00, 0x00],
    [0x00, 0x56, 0x36, 0x00, 0x00],
    [0x00, 0x08, 0x14, 0x22, 0x41],
    [0x14, 0x14, 0x14, 0x14, 0x14],
    [0x41, 0x22, 0x14, 0x08, 0x00],
    [0x02, 0x01, 0x51, 0x09, 0x06],
    [0x32, 0x49, 0x79, 0x41, 0x3E],
    [0x7E, 0x11, 0x11, 0x11, 0x7E],
    [0x7F, 0x49, 0x49, 0x49, 0x36],
    [0x3E, 0x41, 0x41, 0x41, 0x22],
    [0x7F, 0x41, 0x41, 0x22, 0x1C],
    [0x7F, 0x49, 0x49, 0x49, 0x41],
    [0x7F, 0x09, 0x09, 0x09, 0x01],
    [0x3E, 0x41, 0x49, 0x49, 0x7A],
    [0x7F, 0x08, 0x08, 0x08, 0x7F],
    [0x00, 0x41, 0x7F, 0x41, 0x00],
    [0x20, 0x40, 0x41, 0x3F, 0x01],
    [0x7F, 0x08, 0x14, 0x22, 0x41],
    [0x7F, 0x40, 0x40, 0x40, 0x40],
    [0x7F, 0x02, 0x0C, 0x02, 0x7F],
    [0x7F, 0x04, 0x08, 0x10, 0x7F],
    [0x3E, 0x41, 0x41, 0x41, 0x3E],
    [0x7F, 0x09, 0x09, 0x09, 0x06],
    [0x3E, 0x41, 0x51, 0x21, 0x5E],
    [0x7F, 0x09, 0x19, 0x29, 0x46],
    [0x46, 0x49, 0x49, 0x49, 0x31],
    [0x01, 0x01, 0x7F, 0x01, 0x01],
    [0x3F, 0x40, 0x40, 0x40, 0x3F],
    [0x1F, 0x20, 0x40, 0x20, 0x1F],
    [0x3F, 0x40, 0x38, 0x40, 0x3F],
    [0x63, 0x14, 0x08, 0x14, 0x63],
    [0x07, 0x08, 0x70, 0x08, 0x07],
    [0x61, 0x51, 0x49, 0x45, 0x43],
    [0x00, 0x7F, 0x41, 0x41, 0x00],
    [0x02, 0x04, 0x08, 0x10, 0x20],
    [0x00, 0x41, 0x41, 0x7F, 0x00],
    [0x04, 0x02, 0x01, 0x02, 0x04],
    [0x40, 0x40, 0x40, 0x40, 0x40],
    [0x00, 0x01, 0x02, 0x04, 0x00],
    [0x20, 0x54, 0x54, 0x54, 0x78],
    [0x7F, 0x48, 0x44, 0x44, 0x38],
    [0x38, 0x44, 0x44, 0x44, 0x20],
    [0x38, 0x44, 0x44, 0x48, 0x7F],
    [0x38, 0x54, 0x54, 0x54, 0x18],
    [0x08, 0x7E, 0x09, 0x01, 0x02],
    [0x0C, 0x52, 0x52, 0x52, 0x3E],
    [0x7F, 0x08, 0x04, 0x04, 0x78],
    [0x00, 0x44, 0x7D, 0x40, 0x00],
    [0x20, 0x40, 0x44, 0x3D, 0x00],
    [0x7F, 0x10, 0x28, 0x44, 0x00],
    [0x00, 0x41, 0x7F, 0x40, 0x00],
    [0x7C, 0x04, 0x18, 0x04, 0x78],
    [0x7C, 0x08, 0x04, 0x04, 0x78],
    [0x38, 0x44, 0x44, 0x44, 0x38],
    [0x7C, 0x14, 0x14, 0x14, 0x08],
    [0x08, 0x14, 0x14, 0x18, 0x7C],
    [0x7C, 0x08, 0x04, 0x04, 0x08],
    [0x48, 0x54, 0x54, 0x54, 0x20],
    [0x04, 0x3F, 0x44, 0x40, 0x20],
    [0x3C, 0x40, 0x40, 0x20, 0x7C],
    [0x1C, 0x20, 0x40, 0x20, 0x1C],
    [0x3C, 0x40, 0x30, 0x40, 0x3C],
    [0x44, 0x28, 0x10, 0x28, 0x44],
    [0x0C, 0x50, 0x50, 0x50, 0x3C],
    [0x44, 0x64, 0x54, 0x4C, 0x44],
    [0x00, 0x08, 0x36, 0x41, 0x00],
    [0x00, 0x00, 0x7F, 0x00, 0x00],
    [0x00, 0x41, 0x36, 0x08, 0x00],
    [0x08, 0x04, 0x08, 0x10, 0x08],
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn silhouette(canvas: u32, side: u32) -> RgbaImage {
        let mut image = RgbaImage::from_pixel(canvas, canvas, Rgba([0, 0, 0, 0]));
        let start = (canvas - side) / 2;
        fill_rect(
            &mut image,
            start,
            start,
            side,
            side,
            Rgba([255, 255, 255, 255]),
        );
        image
    }

    fn alpha_bbox(
        image: &RgbaImage,
        region_x: u32,
        region_y: u32,
        region_width: u32,
        region_height: u32,
    ) -> Option<(u32, u32, u32, u32)> {
        let mut found: Option<(u32, u32, u32, u32)> = None;
        for y in 0..region_height {
            for x in 0..region_width {
                if image.get_pixel(region_x + x, region_y + y)[3] == 0 {
                    continue;
                }
                let bounds = found.get_or_insert((x, y, x, y));
                bounds.0 = bounds.0.min(x);
                bounds.1 = bounds.1.min(y);
                bounds.2 = bounds.2.max(x);
                bounds.3 = bounds.3.max(y);
            }
        }
        found
    }

    fn bbox_size(bounds: (u32, u32, u32, u32)) -> (u32, u32) {
        (bounds.2 - bounds.0 + 1, bounds.3 - bounds.1 + 1)
    }

    #[test]
    fn equal_scale_variants_keep_40_vs_50_centimeter_silhouettes() {
        let s40 = silhouette(1000, 400);
        let s50 = silhouette(1000, 500);
        let comparison = compare_variants(&s40, &s50, 0.5).unwrap();

        assert_eq!(comparison.side_by_side.dimensions(), (2000, 1000));
        assert_eq!(comparison.overlay.dimensions(), (1000, 1000));
        assert_eq!(comparison.difference.dimensions(), (1000, 1000));

        let left = alpha_bbox(&comparison.side_by_side, 0, 0, 1000, 1000).unwrap();
        let right = alpha_bbox(&comparison.side_by_side, 1000, 0, 1000, 1000).unwrap();
        assert_eq!(left, (300, 300, 699, 699));
        assert_eq!(right, (250, 250, 749, 749));
        let (left_width, left_height) = bbox_size(left);
        let (right_width, right_height) = bbox_size(right);
        assert_eq!((left_width, left_height), (400, 400));
        assert_eq!((right_width, right_height), (500, 500));
        assert!((right_width as f64 / left_width as f64 - 1.25).abs() < 1e-9);

        assert_eq!(comparison.stats.total_pixels, 1_000_000);
        assert_eq!(comparison.stats.changed_pixels, 500 * 500 - 400 * 400);
        assert_eq!(comparison.stats.max_channel_delta, 255);
        assert!((comparison.stats.mean_channel_delta - 22.95).abs() < 1e-9);

        assert_eq!(comparison.difference.get_pixel(500, 500).0, [0, 0, 0, 255]);
        assert_eq!(
            comparison.difference.get_pixel(255, 500).0,
            [255, 255, 255, 255]
        );
        assert_eq!(
            comparison.overlay.get_pixel(255, 500).0,
            [255, 255, 255, 128]
        );
        assert_eq!(
            comparison.overlay.get_pixel(500, 500).0,
            [255, 255, 255, 255]
        );

        let transparent = compare_variants(&s40, &s50, 0.0).unwrap();
        assert_eq!(transparent.overlay.as_raw(), s40.as_raw());
        let opaque = compare_variants(&s40, &s50, 1.0).unwrap();
        assert_eq!(opaque.overlay.get_pixel(255, 500).0, [255, 255, 255, 255]);
        assert_eq!(opaque.overlay.get_pixel(100, 500).0, [0, 0, 0, 0]);
    }

    #[test]
    fn variants_reject_mismatched_dimensions_and_bad_opacity() {
        let landscape = RgbaImage::from_pixel(120, 80, Rgba([10, 20, 30, 255]));
        let portrait = RgbaImage::from_pixel(80, 120, Rgba([10, 20, 30, 255]));
        let half_scale = RgbaImage::from_pixel(60, 40, Rgba([10, 20, 30, 255]));

        for other in [&portrait, &half_scale] {
            let error = compare_variants(&landscape, other, 0.5).unwrap_err();
            assert!(
                matches!(error, Error::InvalidInput(ref message) if message.contains("identical dimensions")),
                "unexpected error: {error}"
            );
        }

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.01, 1.01] {
            assert!(matches!(
                compare_variants(&landscape, &landscape, bad),
                Err(Error::InvalidInput(_))
            ));
            assert!(matches!(
                compare_reference(&landscape, &landscape, Alignment::default(), bad),
                Err(Error::InvalidInput(_))
            ));
        }
        assert!(compare_variants(&landscape, &landscape, 0.0).is_ok());
        assert!(compare_variants(&landscape, &landscape, 1.0).is_ok());
    }

    #[test]
    fn reference_offset_aligns_asymmetric_shift() {
        let mut render = RgbaImage::from_pixel(40, 30, Rgba([0, 0, 0, 0]));
        fill_rect(&mut render, 12, 7, 5, 4, Rgba([255, 255, 255, 255]));
        let mut reference = RgbaImage::from_pixel(40, 30, Rgba([0, 0, 0, 0]));
        fill_rect(&mut reference, 4, 11, 5, 4, Rgba([255, 255, 255, 255]));

        let aligned = compare_reference(
            &render,
            &reference,
            Alignment {
                scale: 1.0,
                offset: [8, -4],
            },
            0.5,
        )
        .unwrap();
        assert_eq!(aligned.side_by_side.dimensions(), (80, 30));
        assert_eq!(
            alpha_bbox(&aligned.side_by_side, 0, 0, 40, 30),
            Some((12, 7, 16, 10))
        );
        assert_eq!(
            alpha_bbox(&aligned.side_by_side, 40, 0, 40, 30),
            Some((12, 7, 16, 10))
        );
        assert_eq!(aligned.side_by_side.get_pixel(40 + 4, 11)[3], 0);
        assert_eq!(aligned.stats.changed_pixels, 0);
        assert_eq!(aligned.stats.max_channel_delta, 0);
        assert_eq!(aligned.stats.mean_channel_delta, 0.0);

        let wrong_y = compare_reference(
            &render,
            &reference,
            Alignment {
                scale: 1.0,
                offset: [8, 0],
            },
            0.5,
        )
        .unwrap();
        assert_eq!(
            alpha_bbox(&wrong_y.side_by_side, 40, 0, 40, 30),
            Some((12, 11, 16, 14))
        );
        assert_eq!(wrong_y.stats.changed_pixels, 40);
        assert_eq!(wrong_y.stats.max_channel_delta, 255);
    }

    #[test]
    fn reference_uniform_scale_centers_without_stretching() {
        let render = RgbaImage::from_pixel(60, 60, Rgba([0, 0, 0, 0]));
        let mut reference = RgbaImage::from_pixel(20, 20, Rgba([0, 0, 0, 0]));
        fill_rect(&mut reference, 5, 5, 10, 10, Rgba([255, 255, 255, 255]));

        let comparison = compare_reference(
            &render,
            &reference,
            Alignment {
                scale: 2.0,
                offset: [0, 0],
            },
            1.0,
        )
        .unwrap();
        assert_eq!(comparison.side_by_side.dimensions(), (120, 60));
        assert_eq!(alpha_bbox(&comparison.side_by_side, 0, 0, 60, 60), None);

        let bounds = alpha_bbox(&comparison.side_by_side, 60, 0, 60, 60).unwrap();
        let (width, height) = bbox_size(bounds);
        assert_eq!(width, height);
        assert!((20..=22).contains(&width), "scaled width was {width}");
        assert!(
            (19..=20).contains(&bounds.0) && (19..=20).contains(&bounds.1),
            "scaled marker not centered: {bounds:?}"
        );
        let mut opaque: Option<(u32, u32, u32, u32)> = None;
        for y in 0..60 {
            for x in 0..60 {
                if comparison.side_by_side.get_pixel(60 + x, y).0 == [255, 255, 255, 255] {
                    let entry = opaque.get_or_insert((x, y, x, y));
                    entry.0 = entry.0.min(x);
                    entry.1 = entry.1.min(y);
                    entry.2 = entry.2.max(x);
                    entry.3 = entry.3.max(y);
                }
            }
        }
        let opaque = opaque.expect("scaled marker must have opaque pixels");
        let (opaque_width, opaque_height) = bbox_size(opaque);
        assert_eq!(opaque_width, opaque_height);
        assert!((18..=20).contains(&opaque_width));
        assert_eq!(opaque.0 + opaque.2, 59);
        assert_eq!(opaque.1 + opaque.3, 59);
        assert!(comparison.stats.changed_pixels > 0);
        assert_eq!(comparison.stats.max_channel_delta, 255);
    }

    #[test]
    fn reference_preserves_aspect_ratio_and_alpha_edges() {
        let render = RgbaImage::from_pixel(120, 80, Rgba([0, 0, 0, 0]));
        let mut reference = RgbaImage::from_pixel(80, 120, Rgba([0, 0, 0, 0]));
        fill_rect(&mut reference, 0, 0, 3, 3, Rgba([255, 255, 255, 255]));
        fill_rect(&mut reference, 40, 60, 5, 5, Rgba([255, 255, 255, 255]));

        let centered = compare_reference(&render, &reference, Alignment::default(), 0.5).unwrap();
        assert_eq!(centered.side_by_side.dimensions(), (240, 80));
        assert_eq!(
            alpha_bbox(&centered.side_by_side, 120, 0, 120, 80),
            Some((60, 40, 64, 44))
        );
        assert_eq!(centered.stats.changed_pixels, 25);

        let shifted = compare_reference(
            &render,
            &reference,
            Alignment {
                scale: 1.0,
                offset: [3, -2],
            },
            0.5,
        )
        .unwrap();
        assert_eq!(
            alpha_bbox(&shifted.side_by_side, 120, 0, 120, 80),
            Some((63, 38, 67, 42))
        );

        let small_render = RgbaImage::from_pixel(10, 10, Rgba([0, 0, 0, 0]));
        let mut white_block = RgbaImage::from_pixel(20, 20, Rgba([0, 0, 0, 0]));
        fill_rect(&mut white_block, 5, 5, 10, 10, Rgba([255, 255, 255, 255]));
        let resampled = compare_reference(
            &small_render,
            &white_block,
            Alignment {
                scale: 0.5,
                offset: [0, 0],
            },
            1.0,
        )
        .unwrap();
        let mut partial_pixels = 0u32;
        for y in 0..10 {
            for x in 0..10 {
                let pixel = resampled.side_by_side.get_pixel(10 + x, y);
                if pixel[3] > 0 && pixel[3] < 255 {
                    partial_pixels += 1;
                    assert_eq!(
                        &pixel.0[..3],
                        &[255, 255, 255],
                        "transparent resize leaked dark RGB at ({x}, {y})"
                    );
                }
            }
        }
        assert!(partial_pixels > 0, "expected antialiased alpha edges");
        assert_eq!(
            resampled.side_by_side.get_pixel(15, 5).0,
            [255, 255, 255, 255]
        );
        assert_eq!(resampled.side_by_side.get_pixel(10, 0).0, [0, 0, 0, 0]);
    }

    #[test]
    fn transparency_overlay_and_difference_are_alpha_aware() {
        let mut base = RgbaImage::new(2, 2);
        let mut foreground = RgbaImage::new(2, 2);
        base.put_pixel(0, 0, Rgba([255, 0, 0, 0]));
        foreground.put_pixel(0, 0, Rgba([0, 255, 0, 0]));
        base.put_pixel(1, 0, Rgba([0, 0, 255, 255]));
        foreground.put_pixel(1, 0, Rgba([255, 255, 255, 255]));
        base.put_pixel(0, 1, Rgba([0, 0, 0, 255]));
        foreground.put_pixel(0, 1, Rgba([0, 0, 0, 128]));
        base.put_pixel(1, 1, Rgba([0, 0, 0, 0]));
        foreground.put_pixel(1, 1, Rgba([255, 255, 255, 128]));

        let half = compare_variants(&base, &foreground, 0.5).unwrap();
        assert_eq!(half.overlay.get_pixel(0, 0).0, [255, 0, 0, 0]);
        assert_eq!(half.overlay.get_pixel(1, 0).0, [128, 128, 255, 255]);
        assert_eq!(half.overlay.get_pixel(0, 1).0, [0, 0, 0, 255]);
        assert_eq!(half.overlay.get_pixel(1, 1).0, [255, 255, 255, 64]);

        assert_eq!(half.difference.get_pixel(0, 0).0, [0, 0, 0, 255]);
        assert_eq!(half.difference.get_pixel(1, 0).0, [255, 255, 0, 255]);
        assert_eq!(half.difference.get_pixel(0, 1).0, [127, 127, 127, 255]);
        assert_eq!(half.difference.get_pixel(1, 1).0, [128, 128, 128, 255]);
        assert_eq!(half.stats.changed_pixels, 3);
        assert_eq!(half.stats.total_pixels, 4);
        assert_eq!(half.stats.max_channel_delta, 255);
        assert!((half.stats.mean_channel_delta - 106.25).abs() < 1e-9);

        let none = compare_variants(&base, &foreground, 0.0).unwrap();
        assert_eq!(none.overlay, base);
        let full = compare_variants(&base, &foreground, 1.0).unwrap();
        assert_eq!(full.overlay.get_pixel(0, 0).0, [255, 0, 0, 0]);
        assert_eq!(full.overlay.get_pixel(1, 0).0, [255, 255, 255, 255]);
        assert_eq!(full.overlay.get_pixel(1, 1).0, [255, 255, 255, 128]);
    }

    #[test]
    fn contact_sheet_draws_labels_at_native_scale_over_checkerboard() {
        let t40 = silhouette(120, 40);
        let t50 = silhouette(120, 50);
        let tiles = [
            Tile {
                label: "40 cm",
                image: &t40,
            },
            Tile {
                label: "50 cm",
                image: &t50,
            },
        ];
        let sheet = contact_sheet(&tiles, 2).unwrap();
        assert_eq!(sheet.dimensions(), (276, 170));
        assert_eq!(sheet.get_pixel(0, 0), &SHEET_BACKGROUND);

        let first_x = SHEET_MARGIN;
        let first_image_y = SHEET_MARGIN + HEADER_HEIGHT;
        let second_x = SHEET_MARGIN + 120 + SHEET_GAP;
        assert_eq!(sheet.get_pixel(first_x, SHEET_MARGIN), &HEADER_BACKGROUND);
        assert_eq!(sheet.get_pixel(first_x, first_image_y), &CHECKER_DARK);
        assert_eq!(
            sheet.get_pixel(first_x + CHECKER_SQUARE, first_image_y),
            &CHECKER_LIGHT
        );

        let label_pixels = |x0: u32| {
            let mut count = 0;
            for y in SHEET_MARGIN..SHEET_MARGIN + HEADER_HEIGHT {
                for x in x0..x0 + 120 {
                    if sheet.get_pixel(x, y) == &LABEL_COLOR {
                        count += 1;
                    }
                }
            }
            count
        };
        assert!(label_pixels(first_x) > 0);
        assert!(label_pixels(second_x) > 0);
        assert_ne!(
            sheet.get_pixel(first_x + LABEL_PAD_X, SHEET_MARGIN + LABEL_PAD_Y),
            sheet.get_pixel(second_x + LABEL_PAD_X, SHEET_MARGIN + LABEL_PAD_Y + 4)
        );
        assert_eq!(glyph('é'), glyph('?'));

        let first_bounds = alpha_bbox(&sheet, first_x, first_image_y, 120, 120).unwrap();
        let second_bounds = alpha_bbox(&sheet, second_x, first_image_y, 120, 120).unwrap();
        assert!(first_bounds.0 <= 40 && first_bounds.2 >= 79);
        assert!(second_bounds.0 <= 35 && second_bounds.2 >= 84);
        let mut first_white = (u32::MAX, u32::MAX, 0, 0);
        let mut second_white = (u32::MAX, u32::MAX, 0, 0);
        for y in 0..120 {
            for x in 0..120 {
                if sheet.get_pixel(first_x + x, first_image_y + y).0 == [255, 255, 255, 255] {
                    first_white.0 = first_white.0.min(x);
                    first_white.1 = first_white.1.min(y);
                    first_white.2 = first_white.2.max(x);
                    first_white.3 = first_white.3.max(y);
                }
                if sheet.get_pixel(second_x + x, first_image_y + y).0 == [255, 255, 255, 255] {
                    second_white.0 = second_white.0.min(x);
                    second_white.1 = second_white.1.min(y);
                    second_white.2 = second_white.2.max(x);
                    second_white.3 = second_white.3.max(y);
                }
            }
        }
        assert_eq!(first_white, (40, 40, 79, 79));
        assert_eq!(second_white, (35, 35, 84, 84));
    }

    #[test]
    fn invalid_inputs_and_large_offsets_are_handled() {
        assert!(matches!(contact_sheet(&[], 1), Err(Error::InvalidInput(_))));
        let tile_image = RgbaImage::from_pixel(20, 10, Rgba([0, 0, 0, 0]));
        let tile = [Tile {
            label: "very long label café",
            image: &tile_image,
        }];
        assert!(matches!(
            contact_sheet(&tile, 0),
            Err(Error::InvalidInput(_))
        ));
        assert!(matches!(
            contact_sheet(&tile, 2),
            Err(Error::InvalidInput(_))
        ));
        let clipped = contact_sheet(&tile, 1).unwrap();
        assert_eq!(clipped.dimensions(), (44, 60));
        assert_eq!(clipped.get_pixel(33, 12), &SHEET_BACKGROUND);

        let image = RgbaImage::from_pixel(20, 20, Rgba([1, 2, 3, 255]));
        for bad_scale in [
            0.0,
            -1.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1000.0,
        ] {
            let error = compare_reference(
                &image,
                &image,
                Alignment {
                    scale: bad_scale,
                    offset: [0, 0],
                },
                0.5,
            )
            .unwrap_err();
            assert!(
                matches!(error, Error::InvalidInput(_)),
                "scale {bad_scale} produced {error}"
            );
        }

        let mut base = RgbaImage::from_pixel(4, 4, Rgba([0, 0, 0, 0]));
        base.put_pixel(2, 1, Rgba([255, 255, 255, 255]));
        let offscreen = compare_reference(
            &base,
            &base,
            Alignment {
                scale: 1.0,
                offset: [i32::MAX, i32::MIN],
            },
            0.5,
        )
        .unwrap();
        assert_eq!(offscreen.side_by_side.dimensions(), (8, 4));
        assert_eq!(alpha_bbox(&offscreen.side_by_side, 4, 0, 4, 4), None);
        assert_eq!(offscreen.stats.changed_pixels, 1);
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "bk-images-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn load_and_save_accept_png_and_jpeg_only() {
        let dir = TempDir::new("io");
        let image = RgbaImage::from_raw(
            3,
            2,
            vec![
                255, 0, 0, 0, 10, 20, 30, 128, 255, 255, 255, 255, 0, 0, 0, 0, 1, 2, 3, 4, 100,
                150, 200, 255,
            ],
        )
        .unwrap();
        let png_path = dir.path().join("roundtrip.png");
        save_png(&png_path, &image).unwrap();
        assert_eq!(load(&png_path).unwrap(), image);

        let wide = RgbaImage::from_pixel(9000, 1, Rgba([1, 2, 3, 255]));
        save_png(&dir.path().join("wide-output.png"), &wide).unwrap();

        let renamed_path = dir.path().join("actually-png.jpg");
        std::fs::copy(&png_path, &renamed_path).unwrap();
        assert_eq!(load(&renamed_path).unwrap(), image);

        let jpeg_path = dir.path().join("solid.jpg");
        let rgb = image::RgbImage::from_pixel(8, 8, image::Rgb([200, 40, 30]));
        let file = std::fs::File::create(&jpeg_path).unwrap();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(file, 95);
        encoder.encode_image(&rgb).unwrap();
        let decoded = load(&jpeg_path).unwrap();
        assert_eq!(decoded.dimensions(), (8, 8));
        let pixel = decoded.get_pixel(4, 4).0;
        assert_eq!(pixel[3], 255);
        assert!((pixel[0] as i32 - 200).abs() <= 8);
        assert!((pixel[1] as i32 - 40).abs() <= 8);
        assert!((pixel[2] as i32 - 30).abs() <= 8);

        let gif_path = dir.path().join("unsupported.gif");
        std::fs::write(&gif_path, b"GIF89a\x01\x00\x01\x00\x00\x00\x00;").unwrap();
        let error = load(&gif_path).unwrap_err();
        assert!(
            matches!(error, Error::InvalidInput(ref message) if message.contains("PNG and JPEG")),
            "unexpected error: {error}"
        );

        let garbage_path = dir.path().join("garbage.png");
        std::fs::write(&garbage_path, b"not an image").unwrap();
        assert!(matches!(load(&garbage_path), Err(Error::Decode(_))));
        assert!(matches!(
            load(&dir.path().join("missing.png")),
            Err(Error::Io(_))
        ));
        assert!(matches!(
            save_png(&dir.path().join("missing/out.png"), &image),
            Err(Error::Io(_))
        ));
    }
}
