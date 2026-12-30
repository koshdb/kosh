//! A single raster at a time. Keep the source bytes for local page turns, never
//! the parser's cache of decoded streams, fonts or embedded images.
use super::*;
use hayro::{
    PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
    hayro_syntax::Pdf, vello_cpu::color::palette::css::WHITE,
};

pub(super) struct Document {
    pub source: Arc<Vec<u8>>,
    pub index: usize,
    pub count: usize,
}

fn scale(width: f32, height: f32) -> Result<f32> {
    let factor = (2048.0 / width.max(height)).min(2.0);
    ensure!(
        [width, height]
            .iter()
            .all(|n| n.is_finite() && (1.0..=2049.0).contains(&(n * factor))),
        "Unsupported PDF page dimensions"
    );
    Ok(factor)
}

pub(super) fn render(source: Arc<Vec<u8>>, index: usize) -> Result<Raster> {
    let pdf = Pdf::new(source.clone())
        .context("Cannot open this PDF. Check for password protection or damage.")?;
    let pages = pdf.pages();
    let count = pages.len();
    ensure!(index < count, "Page unavailable in this PDF");
    let page = &pages[index];
    let (w, h) = page.render_dimensions();
    let factor = scale(w, h)?;
    let bitmap = hayro::render(
        page,
        &RenderCache::new(),
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings {
            x_scale: factor,
            y_scale: factor,
            bg_color: WHITE,
        },
    );
    let width = u32::from(bitmap.width());
    let height = u32::from(bitmap.height());
    let pixels = image::RgbaImage::from_raw(width, height, bitmap.data_as_u8_slice().to_vec())
        .context("Could not read PDF page pixels")?;
    Ok(Raster {
        image: render_image(pixels),
        width,
        height,
        document: Some(Document {
            source,
            index,
            count,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_and_extreme_page_dimensions() {
        for width in [0., -10., f32::NAN, f32::INFINITY, f32::MAX] {
            assert!(scale(width, 300.).is_err());
        }
        assert!(scale(10_000., 10_000.).unwrap() * 10_000. <= 2048.);
        assert!(render(Arc::new(b"invalid".to_vec()), 0).is_err());
    }

    #[test]
    fn opens_both_pages_without_a_second_download() {
        let source = Arc::new(
            b"%PDF-1.4\n\
            1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
            2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj\n\
            3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 30 20] >> endobj\n\
            4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 20 30] >> endobj\n\
            trailer << /Size 5 /Root 1 0 R >>\n%%EOF"
                .to_vec(),
        );
        let first = render(source.clone(), 0).unwrap();
        assert_eq!((first.width, first.height), (60, 40));
        let doc = first.document.unwrap();
        assert_eq!((doc.index, doc.count), (0, 2));
        assert!(Arc::ptr_eq(&doc.source, &source));
        let second = render(doc.source, 1).unwrap();
        assert_eq!((second.width, second.height), (40, 60));
        assert!(render(source, 2).is_err());
    }
}
