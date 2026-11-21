use std::sync::Arc;

use anyhow::{Context as _, Result};
use futures::channel::oneshot;
use gpui::{BackgroundExecutor, RenderImage, Task};
use image::Frame;
use smallvec::smallvec;

use crate::{links, raster};
pub use raster::{MAX_DIMENSION, MAX_FILE_SIZE, PageSize, RasterSize};

struct Request {
    index: usize,
    size: RasterSize,
    response: oneshot::Sender<Result<Arc<RenderImage>>>,
}

pub struct Renderer {
    requests: async_channel::Sender<Request>,
    _worker: Task<()>,
}

pub struct DocumentMetadata {
    pub pages: Vec<PageSize>,
    pub links: Vec<Vec<links::PageLink>>,
    pub text: Vec<crate::text::PageText>,
}

impl Renderer {
    pub async fn new(
        bytes: Arc<Vec<u8>>,
        executor: &BackgroundExecutor,
    ) -> Result<(Arc<Self>, DocumentMetadata)> {
        let (requests, receiver) = async_channel::bounded::<Request>(1);
        let (initialized, ready) = oneshot::channel();
        // Native page handles borrow the document. Keep their creation, use,
        // and destruction on one dedicated executor, including across awaits.
        let executor = executor.scheduler_executor();
        let worker = executor.spawn_dedicated(move |_| async move {
            let document = match raster::open(bytes.clone()) {
                Ok(document) => document,
                Err(error) => {
                    if initialized.send(Err(error)).is_err() {
                        return;
                    }
                    return;
                }
            };
            let pdfium = match raster::pdfium() {
                Ok(pdfium) => pdfium,
                Err(error) => {
                    if initialized.send(Err(error)).is_err() {
                        return;
                    }
                    return;
                }
            };
            let native = match pdfium.load_pdf_from_byte_slice(bytes.as_slice(), None) {
                Ok(document) => document,
                Err(error) => {
                    if initialized.send(Err(error.into())).is_err() {
                        return;
                    }
                    return;
                }
            };
            let metadata = (|| -> Result<DocumentMetadata> {
                Ok(DocumentMetadata {
                    pages: raster::metadata(&document)?,
                    links: links::read(&document),
                    text: native
                        .pages()
                        .iter()
                        .map(|page| raster::page_text(&page))
                        .collect::<Result<_>>()?,
                })
            })();
            let valid = metadata.is_ok();
            if initialized.send(metadata).is_err() || !valid {
                return;
            }
            while let Ok(request) = receiver.recv().await {
                if request.response.is_canceled() {
                    continue;
                }
                let result = raster::render_page(&native, request.index, request.size)
                    .and_then(|pixels| render_image(pixels, request.size));
                // A view may close during synchronous interpretation. Its
                // canceled response is expected, not a worker failure.
                if request.response.send(result).is_err() {
                    continue;
                }
            }
        });
        let renderer = Arc::new(Self {
            requests,
            _worker: worker,
        });
        let metadata = ready
            .await
            .context("PDF renderer stopped while opening document")??;
        Ok((renderer, metadata))
    }

    pub async fn render(&self, index: usize, size: RasterSize) -> Result<Arc<RenderImage>> {
        let (response, result) = oneshot::channel();
        self.requests
            .send(Request {
                index,
                size,
                response,
            })
            .await
            .map_err(|_| anyhow::anyhow!("PDF renderer stopped"))?;
        result
            .await
            .context("PDF renderer stopped while rendering page")?
    }
}

fn render_image(pixels: Vec<u8>, size: RasterSize) -> Result<Arc<RenderImage>> {
    let buffer = image::RgbaImage::from_raw(size.width.into(), size.height.into(), pixels)
        .context("Invalid rendered PDF bitmap")?;
    Ok(Arc::new(RenderImage::new(smallvec![Frame::new(buffer)])))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use raster::{bounded_scale, open};

    #[test]
    fn capped_zoom_uses_identical_raster_dimensions() {
        let page = PageSize {
            width: 640.0,
            height: 800.0,
        };
        let capped = RasterSize::for_page(page, 3.0, MAX_DIMENSION);
        assert_eq!(capped, RasterSize::for_page(page, 4.0, MAX_DIMENSION));
        assert!(capped.covers(RasterSize::for_page(page, 1.0, MAX_DIMENSION)));
        assert!(capped.pixels() <= usize::from(MAX_DIMENSION).pow(2));
    }

    #[gpui::test]
    async fn worker_reuses_document_and_shuts_down(cx: &mut gpui::TestAppContext) {
        let (renderer, metadata) = Renderer::new(sample_pdf(), &cx.executor())
            .await
            .expect("worker opens PDF");
        let size = RasterSize::for_page(metadata.pages[0], 1.0, MAX_DIMENSION);
        let first = renderer.render(0, size).await.expect("first render");
        let second = renderer
            .render(0, size)
            .await
            .expect("cached interpreter render");
        assert_eq!(first.as_bytes(0), second.as_bytes(0));
        assert!(renderer.render(100, size).await.is_err());
        let weak = Arc::downgrade(&renderer);
        drop(renderer);
        cx.run_until_parked();
        assert!(weak.upgrade().is_none(), "worker must not retain its owner");
    }

    fn metadata(bytes: Arc<Vec<u8>>) -> Result<Vec<PageSize>> {
        raster::metadata(&open(bytes)?)
    }

    fn render_page(
        bytes: Arc<Vec<u8>>,
        index: usize,
        scale: f32,
        max_dimension: u16,
    ) -> Result<Arc<RenderImage>> {
        let document = open(bytes.clone())?;
        let pages = raster::metadata(&document)?;
        let page = pages.get(index).context("page does not exist")?;
        let pdfium = raster::pdfium()?;
        let native = pdfium.load_pdf_from_byte_slice(bytes.as_slice(), None)?;
        let size = RasterSize::for_page(*page, scale, max_dimension);
        render_image(raster::render_page(&native, index, size)?, size)
    }

    pub fn text_pdf(rotation: i32) -> Arc<Vec<u8>> {
        let stream =
            "BT /F1 14 Tf 20 250 Td (Hello caf\\351 PDF) Tj 0 -20 Td (Second PDF line) Tj ET\n";
        pdf_with_objects(&[
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /CropBox [10 20 210 320] /Rotate {rotation} /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>"
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .into(),
            format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
        ])
    }

    #[gpui::test]
    async fn extracts_unicode_and_aligns_text_on_rotated_cropped_pages(
        cx: &mut gpui::TestAppContext,
    ) {
        for rotation in [0, 90, 180, 270] {
            let (_, metadata) = Renderer::new(text_pdf(rotation), &cx.executor())
                .await
                .expect("text PDF opens");
            let page = metadata.pages.first().expect("page");
            let text = metadata.text.first().expect("text");
            let value = text
                .characters
                .iter()
                .map(|character| character.value)
                .collect::<String>();
            assert!(value.contains("Hello café PDF"), "{value:?}");
            assert_eq!(crate::text::search(&metadata.text, "pdf").len(), 2);
            for character in &text.characters {
                if character.value.is_whitespace() {
                    continue;
                }
                assert!(
                    character.bounds.left >= 0.0 && character.bounds.right <= page.width,
                    "rotation {rotation}: {character:?}"
                );
                assert!(
                    character.bounds.top >= 0.0 && character.bounds.bottom <= page.height,
                    "rotation {rotation}: {character:?}"
                );
            }
        }
    }

    pub fn sample_pdf() -> Arc<Vec<u8>> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 5 0 R >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 200] /Contents 5 0 R >>".to_string(),
            {
                let stream = "1 0 0 rg 10 10 100 100 re f\n";
                format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len())
            },
        ];
        pdf_with_objects(&objects)
    }

    pub fn linked_pdf() -> Arc<Vec<u8>> {
        pdf_with_objects(&[
            "<< /Type /Catalog /Pages 2 0 R /Names << /Dests << /Names [(chapter) [4 0 R /XYZ 0 500 null]] >> >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Annots [5 0 R] >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 600] >>".into(),
            "<< /Type /Annot /Subtype /Link /Rect [10 240 110 270] /A << /S /GoTo /D (chapter) >> >>".into(),
        ])
    }

    pub fn pdf_with_objects(objects: &[String]) -> Arc<Vec<u8>> {
        let mut bytes = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(bytes.len());
            bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
        }
        let xref = bytes.len();
        bytes.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets {
            bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        Arc::new(bytes)
    }

    #[test]
    fn reads_mixed_page_sizes_and_renders_content() {
        let bytes = sample_pdf();
        let pages = metadata(bytes.clone()).expect("valid PDF");
        assert_eq!(pages.len(), 2);
        assert_eq!((pages[0].width, pages[0].height), (200.0, 300.0));
        assert_eq!((pages[1].width, pages[1].height), (400.0, 200.0));
        let rendered = render_page(bytes.clone(), 0, 1.0, MAX_DIMENSION).expect("rendered page");
        assert_eq!(
            rendered.size(0),
            gpui::size(gpui::DevicePixels(200), gpui::DevicePixels(300))
        );
        let pixels = rendered.as_bytes(0).expect("pixel buffer");
        assert!(
            pixels
                .chunks_exact(4)
                .any(|pixel| pixel == [0, 0, 255, 255]),
            "red PDF rectangle must render as BGRA"
        );
        assert!(
            pixels
                .chunks_exact(4)
                .any(|pixel| pixel == [255, 255, 255, 255]),
            "page background must be opaque white"
        );
        assert!(render_page(bytes, 2, 1.0, MAX_DIMENSION).is_err());
    }

    #[test]
    fn rejects_invalid_documents() {
        assert!(metadata(Arc::new(b"not a PDF".to_vec())).is_err());
    }

    #[test]
    fn limits_raster_size_without_changing_aspect_ratio() {
        let page = PageSize {
            width: 100_000.0,
            height: 1000.0,
        };
        let scale = bounded_scale(page, 4.0, MAX_DIMENSION);
        assert_eq!(page.width * scale, f32::from(MAX_DIMENSION));
        assert!((page.height * scale - 20.48).abs() < 0.001);
    }
}
