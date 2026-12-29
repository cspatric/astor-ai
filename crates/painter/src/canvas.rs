//! What the model starts from, in a size that it paints well.

use std::io::Cursor;

use astor_protocol::painting::Shape;
use image::{
    DynamicImage, ImageDecoder as _, ImageFormat, ImageReader, ImageResult, RgbImage, Rgba, RgbaImage, imageops,
};

/// About as many as when the model learned to change pictures. The sizes below
/// are so close that what was painted here keeps its own.
const PIXELS: f64 = 1_040_000.0;
/// The model paints in squares of this side.
const GRID: u32 = 16;
/// How many times longer than the other a side may be.
const LONGEST: u32 = 4;

pub const fn size(shape: Shape) -> (u32, u32) {
    match shape {
        Shape::Square => (1024, 1024),
        Shape::Wide => (1344, 768),
        Shape::Tall => (768, 1344),
    }
}

/// A picture that is going to be changed.
pub struct Original {
    pub png: Vec<u8>,
    pub size: (u32, u32),
}

impl Original {
    /// Or what is wrong with it, for whoever named it.
    pub fn read(file: &[u8]) -> Result<Self, &'static str> {
        const UNREADABLE: &str = "this is not a picture that can be changed. Only PNG, JPEG, and WebP files are.";
        let picture = upright(file).map_err(|_| UNREADABLE)?;
        let (width, height) = (picture.width(), picture.height());
        if width.max(height) > width.min(height).saturating_mul(LONGEST) {
            return Err("this picture is too long and narrow to be changed.");
        }
        let size = similar(width, height);
        let mut png = Cursor::new(Vec::new());
        on_paper(&picture, size).write_to(&mut png, ImageFormat::Png).map_err(|_| UNREADABLE)?;
        Ok(Self { png: png.into_inner(), size })
    }
}

/// Phones write down how they were held instead of turning the picture.
fn upright(file: &[u8]) -> ImageResult<DynamicImage> {
    let mut decoder = ImageReader::new(Cursor::new(file)).with_guessed_format()?.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    Ok(picture)
}

/// The model does not know what it is to see through something.
fn on_paper(picture: &DynamicImage, (width, height): (u32, u32)) -> RgbImage {
    let picture = picture.resize_exact(width, height, imageops::FilterType::Lanczos3);
    let mut paper = RgbaImage::from_pixel(width, height, Rgba([255; 4]));
    imageops::overlay(&mut paper, &picture.to_rgba8(), 0, 0);
    DynamicImage::ImageRgba8(paper).to_rgb8()
}

/// The size with these proportions that the model paints well.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "small and positive")]
fn similar(width: u32, height: u32) -> (u32, u32) {
    let scale = (PIXELS / (f64::from(width) * f64::from(height))).sqrt();
    let side = |length: u32| ((f64::from(length) * scale / f64::from(GRID)).round() as u32).max(1) * GRID;
    (side(width), side(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(picture: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut file = Cursor::new(Vec::new());
        picture.write_to(&mut file, format).unwrap();
        file.into_inner()
    }

    #[test]
    fn a_picture_keeps_its_proportions_in_a_size_that_the_model_paints() {
        for (from, to) in [((4000, 3000), (1184, 880)), ((300, 300), (1024, 1024)), ((1080, 2400), (688, 1520))] {
            assert_eq!(similar(from.0, from.1), to);
        }
        for (width, height) in [Shape::Square, Shape::Wide, Shape::Tall].map(size) {
            assert_eq!(similar(width, height), (width, height), "it may be changed many times");
        }
    }

    #[test]
    fn what_was_transparent_becomes_paper() {
        let clear = DynamicImage::ImageRgba8(RgbaImage::from_pixel(8, 8, Rgba([0; 4])));
        for format in [ImageFormat::Png, ImageFormat::WebP] {
            let original = Original::read(&file(&clear, format)).unwrap();
            let seen = image::load_from_memory(&original.png).unwrap().to_rgb8();
            assert_eq!((original.size, seen.dimensions()), ((1024, 1024), (1024, 1024)));
            assert_eq!(seen.get_pixel(5, 5).0, [255; 3]);
        }
    }

    #[test]
    fn what_cannot_be_changed_is_told_apart() {
        let refusal = |file: &[u8]| Original::read(file).err().unwrap();
        assert!(refusal(b"%PDF-1.7").contains("Only PNG, JPEG, and WebP"));
        assert!(refusal(&file(&RgbImage::new(90, 20).into(), ImageFormat::Png)).contains("long and narrow"));
    }

    #[test]
    fn a_photo_taken_sideways_is_put_upright() {
        // Wider than tall, with the note that it has to be turned.
        let mut photo = file(&RgbImage::new(80, 40).into(), ImageFormat::Jpeg);
        let note = b"\xff\xe1\x00\x22Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        photo.splice(2..2, note.iter().copied());
        let (width, height) = Original::read(&photo).unwrap().size;
        assert!(height > width);
    }
}
