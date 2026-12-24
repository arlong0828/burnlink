//! `process-image` subcommand. Runs inside the sandbox and turns one untrusted image into a
//! freshly encoded image and thumbnail. Only pixels survive, so all metadata is gone.

use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};
use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbImage, RgbaImage,
    codecs::{jpeg::JpegEncoder, png::PngDecoder, webp::WebPDecoder},
    imageops::FilterType,
    metadata::Orientation,
};
use std::{
    fs::File,
    io::{BufReader, BufWriter, Write},
    path::Path,
};

pub const INPUT: &str = "input";
pub const OUTPUT: &str = "output";
pub const THUMBNAIL: &str = "thumbnail.jpg";

/// Larger results are scaled down, which also bounds their encoded size.
const OUTPUT_MAX_SIDE: u32 = 4096;
const THUMBNAIL_MAX_SIDE: u32 = 480;
const DECODER_MAX_ALLOC: u64 = 400 * 1024 * 1024;
const OPACITY: f32 = 0.6;

type Error = Box<dyn std::error::Error>;

/// Arguments: mime, maximum side, maximum pixels, font path, watermark text.
/// Prints `ok <mime> <width> <height> <thumbnail width> <thumbnail height>` or `reject <code>`.
pub fn main(args: &[String]) -> i32 {
    let line = match process(args) {
        Ok(line) => line,
        Err(_) => "reject undecodable".to_owned(),
    };
    println!("{line}");
    0
}

fn process(args: &[String]) -> Result<String, Error> {
    let [mime, max_side, max_pixels, font, text] = args else {
        return Err("missing arguments".into());
    };
    let format = match mime.as_str() {
        "image/jpeg" => ImageFormat::Jpeg,
        "image/png" => ImageFormat::Png,
        "image/webp" => ImageFormat::WebP,
        _ => return Err("unknown type".into()),
    };
    let input = Path::new(INPUT);
    let open = || File::open(input).map(BufReader::new);
    let animated = match format {
        ImageFormat::Png => PngDecoder::new(open()?)?.is_apng()?,
        ImageFormat::WebP => WebPDecoder::new(open()?)?.has_animation(),
        _ => false,
    };
    if animated {
        return Ok("reject animated".to_owned());
    }
    let mut limits = Limits::default();
    limits.max_alloc = Some(DECODER_MAX_ALLOC);
    let mut reader = ImageReader::with_format(open()?, format);
    reader.limits(limits);
    // Dimensions come from the header, before any pixel memory is allocated.
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    let max_side: u32 = max_side.parse()?;
    if width.max(height) > max_side
        || u64::from(width) * u64::from(height) > max_pixels.parse::<u64>()?
    {
        return Ok("reject dimensions".to_owned());
    }
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder)?;
    if image.width().max(image.height()) > OUTPUT_MAX_SIDE {
        image = image.resize(OUTPUT_MAX_SIDE, OUTPUT_MAX_SIDE, FilterType::Triangle);
    }
    image.apply_orientation(orientation);
    let mut pixels = image.into_rgba8();
    draw_watermark(&mut pixels, &std::fs::read(font)?, text)?;

    let transparent = pixels.pixels().any(|pixel| pixel.0[3] != 255);
    let (width, height) = pixels.dimensions();
    let mut output = BufWriter::new(File::create(OUTPUT)?);
    let output_mime = if transparent {
        pixels.write_to(&mut output, ImageFormat::Png)?;
        "image/png"
    } else {
        JpegEncoder::new_with_quality(&mut output, 88).encode_image(&flatten(&pixels))?;
        "image/jpeg"
    };
    output.flush()?;
    let thumbnail = DynamicImage::ImageRgb8(flatten(&pixels)).thumbnail(
        THUMBNAIL_MAX_SIDE.min(width),
        THUMBNAIL_MAX_SIDE.min(height),
    );
    let mut file = BufWriter::new(File::create(THUMBNAIL)?);
    JpegEncoder::new_with_quality(&mut file, 80).encode_image(&thumbnail)?;
    file.flush()?;
    Ok(format!(
        "ok {output_mime} {width} {height} {} {}",
        thumbnail.width(),
        thumbnail.height()
    ))
}

/// Puts transparent areas on white.
fn flatten(pixels: &RgbaImage) -> RgbImage {
    RgbImage::from_fn(pixels.width(), pixels.height(), |x, y| {
        let [r, g, b, a] = pixels.get_pixel(x, y).0;
        let blend = |value: u8| mix(255, value, f32::from(a) / 255.0);
        image::Rgb([blend(r), blend(g), blend(b)])
    })
}

fn mix(below: u8, above: u8, opacity: f32) -> u8 {
    (f32::from(below) + (f32::from(above) - f32::from(below)) * opacity).round() as u8
}

/// Bottom right corner, white on a dark shadow, readable on any background.
fn draw_watermark(pixels: &mut RgbaImage, font: &[u8], text: &str) -> Result<(), Error> {
    let font = FontRef::try_from_slice(font)?;
    let (width, height) = (pixels.width() as f32, pixels.height() as f32);
    let measure = |size: f32| -> f32 {
        let scaled = font.as_scaled(PxScale::from(size));
        text.chars()
            .map(|c| scaled.h_advance(scaled.glyph_id(c)))
            .sum()
    };
    let mut size = (width.min(height) / 20.0).clamp(12.0, 96.0);
    let available = width * 0.9;
    if measure(size) > available {
        size *= available / measure(size);
    }
    let margin = size / 2.0;
    let baseline = height - margin;
    for (offset, color) in [((size / 14.0).max(1.0), 0_u8), (0.0, 255)] {
        let scaled = font.as_scaled(PxScale::from(size));
        let mut x = width - margin - measure(size);
        for c in text.chars() {
            let id = scaled.glyph_id(c);
            let glyph = id.with_scale_and_position(size, point(x + offset, baseline + offset));
            x += scaled.h_advance(id);
            let Some(outline) = font.outline_glyph(glyph) else {
                continue;
            };
            let bounds = outline.px_bounds();
            outline.draw(|dx, dy, coverage| {
                let (px, py) = (bounds.min.x + dx as f32, bounds.min.y + dy as f32);
                if px < 0.0 || py < 0.0 || px >= width || py >= height {
                    return;
                }
                let pixel = pixels.get_pixel_mut(px as u32, py as u32);
                let opacity = coverage.clamp(0.0, 1.0) * OPACITY;
                for channel in &mut pixel.0[..3] {
                    *channel = mix(*channel, color, opacity);
                }
                // Stays visible on transparent areas.
                pixel.0[3] = mix(pixel.0[3], 255, opacity);
            });
        }
    }
    Ok(())
}
