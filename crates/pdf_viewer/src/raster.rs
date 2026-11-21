use std::sync::Arc;

use anyhow::Context as _;
use anyhow::{Result, anyhow, ensure};
use hayro_syntax::Pdf;
use pdfium_render::prelude::*;

// Keep each output bitmap within the texture atlas limits and 16 MiB.
pub const MAX_DIMENSION: u16 = 2048;
pub const MAX_FILE_SIZE: u64 = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct PageSize {
    pub width: f32,
    pub height: f32,
}

pub fn open(bytes: Arc<Vec<u8>>) -> Result<Pdf> {
    Pdf::new(bytes)
        .map_err(|error| anyhow!("Cannot open PDF (it may require a password): {error:?}"))
}

pub fn metadata(document: &Pdf) -> Result<Vec<PageSize>> {
    ensure!(!document.pages().is_empty(), "This PDF has no pages");
    document
        .pages()
        .iter()
        .map(|page| {
            let (width, height) = page.render_dimensions();
            ensure!(
                width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0,
                "This PDF contains invalid page dimensions"
            );
            Ok(PageSize { width, height })
        })
        .collect()
}

pub fn bounded_scale(size: PageSize, scale: f32, max_dimension: u16) -> f32 {
    scale
        .min(f32::from(max_dimension) / size.width)
        .min(f32::from(max_dimension) / size.height)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RasterSize {
    pub width: u16,
    pub height: u16,
}

impl RasterSize {
    pub fn for_page(page: PageSize, scale: f32, max_dimension: u16) -> Self {
        let max_dimension = max_dimension.clamp(1, MAX_DIMENSION);
        let scale = bounded_scale(page, scale, max_dimension);
        Self {
            width: (page.width * scale)
                .ceil()
                .clamp(1.0, f32::from(max_dimension)) as u16,
            height: (page.height * scale)
                .ceil()
                .clamp(1.0, f32::from(max_dimension)) as u16,
        }
    }

    pub fn pixels(self) -> usize {
        usize::from(self.width) * usize::from(self.height)
    }

    pub fn covers(self, other: Self) -> bool {
        self.width >= other.width && self.height >= other.height
    }
}

pub fn pdfium() -> Result<&'static Pdfium> {
    // pdfium-render permits binding the native library only once per process.
    static PDFIUM: std::sync::OnceLock<Result<Pdfium, String>> = std::sync::OnceLock::new();
    match PDFIUM.get_or_init(|| load_pdfium().map_err(|error| format!("{error:#}"))) {
        Ok(pdfium) => Ok(pdfium),
        Err(error) => Err(anyhow!("{error}")),
    }
}

fn load_pdfium() -> Result<Pdfium> {
    let executable = std::env::current_exe().context("Cannot locate PDFium beside application")?;
    let directory = executable
        .parent()
        .context("Application directory missing")?;
    let paths = [
        directory.to_path_buf(),
        directory.join("../lib"),
        directory.join("../Frameworks"),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/pdfium/{}-{}/lib",
            if cfg!(target_os = "macos") {
                "mac"
            } else if cfg!(target_os = "windows") {
                "win"
            } else {
                "linux"
            },
            if cfg!(target_arch = "aarch64") {
                "arm64"
            } else {
                "x64"
            }
        )),
    ];
    for directory in paths {
        let library = Pdfium::pdfium_platform_library_name_at_path(&directory);
        if library.is_file() {
            return Ok(Pdfium::new(
                Pdfium::bind_to_library(library).context("Cannot load bundled PDFium library")?,
            ));
        }
    }
    anyhow::bail!(
        "Bundled PDFium library missing. Run script/pdfium-fetch before building PDF preview"
    )
}

pub fn render_page(document: &PdfDocument<'_>, index: usize, size: RasterSize) -> Result<Vec<u8>> {
    ensure!(
        size.width > 0
            && size.height > 0
            && size.width <= MAX_DIMENSION
            && size.height <= MAX_DIMENSION,
        "Invalid PDF raster dimensions"
    );
    let index = i32::try_from(index).context("PDF page index is too large")?;
    let page = document.pages().get(index)?;
    let bitmap = page.render_with_config(
        &PdfRenderConfig::new().set_fixed_size(size.width.into(), size.height.into()),
    )?;
    let mut pixels = bitmap.as_rgba_bytes();
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Ok(pixels)
}

pub fn page_text(page: &PdfPage<'_>) -> Result<crate::text::PageText> {
    let text = page.text()?;
    let factor = 16.0;
    let config = PdfRenderConfig::new().set_fixed_size(
        (page.width().value * factor).round() as i32,
        (page.height().value * factor).round() as i32,
    );
    let mut characters = Vec::new();
    for character in text.chars().iter() {
        let Some(value) = character.unicode_char() else {
            continue;
        };
        let rectangle = character.loose_bounds()?;
        let corners = [
            (rectangle.left(), rectangle.top()),
            (rectangle.right(), rectangle.top()),
            (rectangle.left(), rectangle.bottom()),
            (rectangle.right(), rectangle.bottom()),
        ];
        let mut bounds = crate::text::Bounds {
            left: f32::INFINITY,
            top: f32::INFINITY,
            right: f32::NEG_INFINITY,
            bottom: f32::NEG_INFINITY,
        };
        for (x, y) in corners {
            let (x, y) = page.points_to_pixels(x, y, &config)?;
            let (x, y) = (x as f32 / factor, y as f32 / factor);
            bounds.left = bounds.left.min(x);
            bounds.right = bounds.right.max(x);
            bounds.top = bounds.top.min(y);
            bounds.bottom = bounds.bottom.max(y);
        }
        characters.push(crate::text::Character { value, bounds });
    }
    Ok(crate::text::PageText { characters })
}
