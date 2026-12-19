//! Carga de contenido para el panel de vista previa (texto acotado e
//! imágenes reducidas a miniatura). Se ejecuta bajo demanda al cambiar la
//! selección.

use std::path::Path;

use spotlite_core::query::{self, Kind};

/// Contenido listo para pintar en el panel derecho.
#[derive(Debug, Clone)]
pub enum PreviewData {
    Text {
        text: String,
        truncated: bool,
    },
    Image {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    Pdf,
    App,
    Empty,
    Binary,
    Unreadable(String),
}

/// Clasifica y carga una vista previa de archivo (no directorios).
pub fn load_file_preview(path: &Path, name: &str, max_bytes: usize) -> PreviewData {
    let kind = query::kind_of(false, name, &path.to_string_lossy());
    if kind == Kind::App {
        return PreviewData::App;
    }
    if kind == Kind::Pdf {
        return PreviewData::Pdf;
    }
    if kind == Kind::Imagen {
        return match load_image_thumbnail(path) {
            Ok((width, height, rgba)) => PreviewData::Image {
                width,
                height,
                rgba,
            },
            Err(msg) => PreviewData::Unreadable(msg),
        };
    }
    let preview = spotlite_preview::preview_file(path, max_bytes);
    match preview.kind {
        spotlite_preview::PreviewKind::Text => PreviewData::Text {
            text: preview.text,
            truncated: preview.truncated,
        },
        spotlite_preview::PreviewKind::Empty => PreviewData::Empty,
        spotlite_preview::PreviewKind::Binary => PreviewData::Binary,
        spotlite_preview::PreviewKind::Unreadable => PreviewData::Unreadable(preview.text),
    }
}

const MAX_IMAGE_FILE: u64 = 32 * 1024 * 1024;
const MAX_IMAGE_DIM: u32 = 12_000;
const MAX_IMAGE_PIXELS: u64 = 50_000_000;
const MAX_IMAGE_DECODE_ALLOC: u64 = 64 * 1024 * 1024;

fn image_dimensions_allowed(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_IMAGE_DIM
        && height <= MAX_IMAGE_DIM
        && u64::from(width)
            .checked_mul(u64::from(height))
            .is_some_and(|pixels| pixels <= MAX_IMAGE_PIXELS)
}

fn load_image_thumbnail(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    const MAX_W: u32 = 420;
    const MAX_H: u32 = 260;
    let meta = std::fs::metadata(path).map_err(|e| format!("No se pudo leer la imagen: {e}"))?;
    if meta.len() > MAX_IMAGE_FILE {
        return Err("La imagen es demasiado grande (máximo 32 MiB)".into());
    }
    let probe = image::ImageReader::open(path)
        .map_err(|e| format!("No se pudo abrir la imagen: {e}"))?
        .with_guessed_format()
        .map_err(|e| format!("Formato de imagen no reconocido: {e}"))?;
    let (w, h) = probe
        .into_dimensions()
        .map_err(|e| format!("No se pudieron leer las dimensiones: {e}"))?;
    if !image_dimensions_allowed(w, h) {
        return Err(format!(
            "La imagen es demasiado grande ({w}×{h}; máximo {MAX_IMAGE_DIM} px por lado y {} MP)",
            MAX_IMAGE_PIXELS / 1_000_000
        ));
    }
    let mut reader = image::ImageReader::open(path)
        .map_err(|e| format!("No se pudo abrir la imagen: {e}"))?
        .with_guessed_format()
        .map_err(|e| format!("Formato de imagen no reconocido: {e}"))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIM);
    limits.max_image_height = Some(MAX_IMAGE_DIM);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC);
    reader.limits(limits);
    let img = reader
        .decode()
        .map_err(|e| format!("No se pudo decodificar la imagen: {e}"))?;
    let scale = (MAX_W as f32 / w as f32)
        .min(MAX_H as f32 / h as f32)
        .min(1.0);
    let tw = ((w as f32 * scale).round() as u32).max(1);
    let th = ((h as f32 * scale).round() as u32).max(1);
    let rgba = if tw < w || th < h {
        image::imageops::thumbnail(&img, tw, th)
    } else {
        img.to_rgba8()
    };
    let (out_w, out_h) = (rgba.width(), rgba.height());
    Ok((out_w, out_h, rgba.into_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "spotlite-preview-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn loads_text_preview_for_text_file() {
        let dir = scratch_dir("texto");
        let path = dir.join("notas.txt");
        std::fs::write(&path, "hola mundo\ndesde spotlite\n").unwrap();
        match load_file_preview(&path, "notas.txt", 1024) {
            PreviewData::Text { text, truncated } => {
                assert!(text.contains("hola mundo"));
                assert!(!truncated);
            }
            other => panic!("esperaba Text, vino {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loads_image_thumbnail_with_bounded_size() {
        let dir = scratch_dir("imagen");
        let path = dir.join("foto.png");
        let img = image::RgbaImage::from_pixel(900, 600, image::Rgba([10, 20, 30, 255]));
        img.save(&path).unwrap();
        match load_file_preview(&path, "foto.png", 1024) {
            PreviewData::Image {
                width,
                height,
                rgba,
            } => {
                assert!(width <= 420 && height <= 260, "miniatura {width}x{height}");
                assert_eq!(rgba.len(), (width * height * 4) as usize);
            }
            other => panic!("esperaba Image, vino {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn classifies_pdf_and_app_without_reading_files() {
        let pdf = load_file_preview(
            std::path::Path::new(r"C:\noexiste\doc.pdf"),
            "doc.pdf",
            1024,
        );
        assert!(matches!(pdf, PreviewData::Pdf));
        let app = load_file_preview(
            std::path::Path::new(r"shell:AppsFolder\SpotifyAB!Spotify"),
            "Spotify",
            1024,
        );
        assert!(matches!(app, PreviewData::App));
    }

    #[test]
    fn rejects_oversized_image_dimensions_before_decoding() {
        assert!(image_dimensions_allowed(420, 260));
        assert!(!image_dimensions_allowed(12001, 1));
        assert!(!image_dimensions_allowed(8000, 8000));
        assert!(!image_dimensions_allowed(0, 10));

        let dir = scratch_dir("imagen-enorme");
        let path = dir.join("ancha.png");
        let img = image::GrayImage::new(12001, 1);
        img.save(&path).unwrap();
        match load_file_preview(&path, "ancha.png", 1024) {
            PreviewData::Unreadable(msg) => {
                assert!(msg.contains("grande") || msg.contains("dimens"))
            }
            other => panic!("esperaba Unreadable por dimensiones, vino {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
