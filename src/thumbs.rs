//! Grid-view image thumbnails: pure decode/scale into square RGBA canvases.
//!
//! Decoding runs on worker threads (see `ThumbService` in `browser.rs`); this
//! module only turns an image file into a centered, square, packed RGBA buffer
//! suitable for `gdk::MemoryTexture`.

use std::fs;
use std::path::Path;

pub const MAX_THUMB_FILE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedThumb {
    pub width: i32,
    pub height: i32,
    /// Packed RGBA, `width * height * 4` bytes.
    pub pixels: Vec<u8>,
}

/// Folders, size limits and extension/content-type checks for grid previews.
pub fn is_thumbnail_candidate(name: &str, content_type: &str) -> bool {
    if content_type.starts_with("image/") {
        return true;
    }
    const EXTS: &[&str] = &[
        "jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff", "svg",
    ];
    name.rsplit_once('.')
        .map(|(stem, ext)| !stem.is_empty() && EXTS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Decode `path` (first frame for animations) and center it in a transparent
/// `max_dim` x `max_dim` RGBA square, preserving aspect ratio.
pub fn decode_thumbnail(path: &Path, max_dim: i32) -> Result<DecodedThumb, String> {
    if max_dim <= 0 || max_dim > 512 {
        return Err("Invalid thumbnail size".to_string());
    }
    let meta = fs::metadata(path).map_err(|err| format!("Couldn't read image: {err}"))?;
    if meta.len() > MAX_THUMB_FILE_BYTES {
        return Err(format!(
            "Image is too large for a thumbnail ({})",
            crate::format::human_size(meta.len())
        ));
    }
    let inner = (max_dim - 4).max(1);
    let pixbuf = gdk_pixbuf::Pixbuf::from_file_at_scale(path, inner, inner, true)
        .map_err(|err| format!("Couldn't decode image: {err}"))?;
    let pixbuf = if !pixbuf.has_alpha() || pixbuf.n_channels() < 4 {
        pixbuf
            .add_alpha(false, 0, 0, 0)
            .map_err(|_| "Couldn't convert image".to_string())?
    } else {
        pixbuf
    };
    if pixbuf.bits_per_sample() != 8 || pixbuf.n_channels() != 4 {
        return Err("Unsupported image format".to_string());
    }
    let (width, height) = (pixbuf.width(), pixbuf.height());
    if width <= 0 || height <= 0 || width > inner || height > inner {
        return Err("Unexpected thumbnail dimensions".to_string());
    }
    let stride = pixbuf.rowstride() as usize;
    let Some(bytes) = pixbuf.pixel_bytes() else {
        return Err("Couldn't read image pixels".to_string());
    };
    let row_len = width as usize * 4;
    let mut canvas = vec![0u8; (max_dim as usize) * (max_dim as usize) * 4];
    let off_x = (max_dim - width) / 2;
    let off_y = (max_dim - height) / 2;
    for y in 0..height as usize {
        let src_start = y * stride;
        let Some(src) = bytes.get(src_start..src_start + row_len) else {
            return Err("Truncated image pixel data".to_string());
        };
        let dst_row = (y + off_y as usize) * max_dim as usize + off_x as usize;
        let dst_start = dst_row * 4;
        canvas[dst_start..dst_start + row_len].copy_from_slice(src);
    }
    Ok(DecodedThumb {
        width: max_dim,
        height: max_dim,
        pixels: canvas,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_detection() {
        assert!(is_thumbnail_candidate("photo.JPG", ""));
        assert!(is_thumbnail_candidate(
            "clip.webp",
            "application/octet-stream"
        ));
        assert!(is_thumbnail_candidate("logo", "image/svg+xml"));
        assert!(is_thumbnail_candidate("scan.tiff", ""));
        assert!(!is_thumbnail_candidate("file.tar.gz", ""));
        assert!(!is_thumbnail_candidate("noext", ""));
        assert!(!is_thumbnail_candidate(".jpg", ""));
        assert!(!is_thumbnail_candidate("readme.txt", "text/plain"));
    }

    #[test]
    fn decodes_square_thumbnail_with_aspect_and_transparency() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("wide.png");
        // 80x40 opaque red image.
        let src = gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, true, 8, 80, 40).unwrap();
        src.fill(0xff0000ff);
        src.savev(&path, "png", &[]).unwrap();

        let thumb = decode_thumbnail(&path, 72).unwrap();
        assert_eq!(thumb.width, 72);
        assert_eq!(thumb.height, 72);
        assert_eq!(thumb.pixels.len(), 72 * 72 * 4);
        // Wide 80x40 scaled into 68x34 inner box then centered: corner is
        // transparent, center is opaque red.
        let corner = &thumb.pixels[0..4];
        assert_eq!(corner[3], 0);
        let center = ((36 * 72) + 36) * 4;
        assert_eq!(&thumb.pixels[center..center + 4], &[255, 0, 0, 255]);

        assert!(decode_thumbnail(&tmp.path().join("missing.png"), 72).is_err());
        let text = tmp.path().join("not-image.png");
        fs::write(&text, b"not an image").unwrap();
        assert!(decode_thumbnail(&text, 72).is_err());
        assert!(decode_thumbnail(&path, 0).is_err());
    }

    #[test]
    fn rejects_oversized_files_before_decoding() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("huge.png");
        let file = fs::File::create(&path).unwrap();
        file.set_len(MAX_THUMB_FILE_BYTES + 1).unwrap();
        let err = decode_thumbnail(&path, 72).unwrap_err();
        assert!(err.contains("too large"), "{err}");
    }
}
