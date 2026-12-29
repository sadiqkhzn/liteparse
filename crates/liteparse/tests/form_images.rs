//! Images drawn inside a form XObject are extracted, and scans there still count as
//! full-page images.
use liteparse::config::OcrBackend;
use liteparse::stages::{self, ComplexityReason, PageComplexityStats};
use liteparse::types::{ExtractedImage, PdfInput};
use liteparse::{LiteParse, LiteParseConfig, OutputFormat};
use pdfium::Library;

/// 600x800 page with image `/Im1` and form `/Fx1` (drawing `/Im1`).
fn pdf(content: &str, form_matrix: &str) -> Vec<u8> {
    pdf_with_form(content, form_matrix, "0 0 1 1", "/Im1 Do")
}

/// 600x800 page with image `/Im1`, black at the top left and bottom right, and
/// form `/Fx1`.
fn pdf_with_form(content: &str, form_matrix: &str, bbox: &str, form_content: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 7 0 R >> /XObject << /Im1 5 0 R /Fx1 6 0 R >> >> >>".to_string(),
        stream("", content),
        stream(
            "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /ASCIIHexDecode",
            "00FFFF00>",
        ),
        stream(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [{bbox}] /Matrix [{form_matrix}] /Resources << /XObject << /Im1 5 0 R >> >>"
            ),
            form_content,
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_string(),
    ];
    let mut data = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(data.len());
        data.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = data.len();
    data.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        data.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    data.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    data
}

fn stream(dict: &str, content: &str) -> String {
    format!(
        "<< {dict} /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    )
}

fn complexity(bytes: Vec<u8>) -> PageComplexityStats {
    let lib = Library::init();
    // PDFium reads from this buffer lazily, so it must outlive the document.
    let input = PdfInput::Bytes(bytes);
    let document = stages::open(&lib, &input, None, &[]).unwrap();
    let pages = stages::extract(&document, &stages::ExtractRequest::default())
        .unwrap()
        .pages;
    stages::page_complexity(&document, &pages[0]).unwrap()
}

const STAMP: &str = "BT /F1 8 Tf 20 20 Td (Stamp 01) Tj ET";

#[test]
fn scan_inside_form_is_a_full_page_image() {
    let stats = complexity(pdf(&format!("q /Fx1 Do Q {STAMP}"), "600 0 0 800 0 0"));
    assert!(stats.full_page_image);
    assert!(
        stats.reasons.contains(&ComplexityReason::Scanned),
        "{:?}",
        stats.reasons
    );
}

#[test]
fn small_image_inside_form_is_not_a_full_page_image() {
    let stats = complexity(pdf(&format!("q /Fx1 Do Q {STAMP}"), "200 0 0 100 50 50"));
    assert!(!stats.full_page_image);
    assert!(!stats.reasons.contains(&ComplexityReason::Scanned));
    assert!(!stats.reasons.contains(&ComplexityReason::EmbeddedImages));
}

#[test]
fn scan_inside_form_does_not_replace_an_invisible_text_layer() {
    // Born-digital pages often wrap a full-page background in a form; only a
    // top-level scan sends the native text layer to re-OCR.
    let invisible = "BT 3 Tr /F1 8 Tf 20 20 Td (An invisible text layer under the form) Tj ET";
    let stats = complexity(pdf(&format!("q /Fx1 Do Q {invisible}"), "600 0 0 800 0 0"));
    assert!(stats.full_page_image);
    assert!(
        !stats
            .reasons
            .contains(&ComplexityReason::InvisibleTextLayer),
        "{:?}",
        stats.reasons
    );
}

async fn images(bytes: Vec<u8>) -> Vec<ExtractedImage> {
    let result = LiteParse::new(LiteParseConfig {
        ocr_backend: Some(OcrBackend::Tesseract),
        ocr_enabled: false,
        output_format: OutputFormat::Markdown,
        extract_images: true,
        quiet: true,
        ..LiteParseConfig::default()
    })
    .parse_input(PdfInput::Bytes(bytes))
    .await
    .unwrap();
    // The Markdown shows every one of them.
    assert_eq!(result.text.matches("![](").count(), result.images.len());
    result.images
}

fn bbox(image: &ExtractedImage) -> (f32, f32, f32, f32) {
    let b = &image.bbox;
    (b.x, b.y, b.width, b.height)
}

/// The image's size and the brightness of its top left and top right corner.
fn pixels(image: &ExtractedImage) -> ((u32, u32), u8, u8) {
    let gray = image::load_from_memory(&image.bytes).unwrap().to_luma8();
    let corner = |x| gray.get_pixel(x, 0).0[0];
    (gray.dimensions(), corner(0), corner(gray.width() - 1))
}

#[tokio::test]
async fn image_inside_form_is_extracted_like_one_on_the_page() {
    let top = "q 200 0 0 100 50 600 cm /Im1 Do Q";
    let found = images(pdf(
        &format!("q /Fx1 Do Q {top} {STAMP}"),
        "200 0 0 100 50 50",
    ))
    .await;

    assert_eq!(found.len(), 2);
    assert_eq!(bbox(&found[0]), (50.0, 650.0, 200.0, 100.0));
    assert_eq!(bbox(&found[1]), (50.0, 100.0, 200.0, 100.0));
    assert_eq!(pixels(&found[0]), pixels(&found[1]));
    assert_eq!(pixels(&found[0]), ((200, 100), 0, 255));
}

#[tokio::test]
async fn image_flipped_twice_inside_form_is_upright() {
    // A form with a top-left origin, drawing the image flipped back.
    let found = images(pdf_with_form(
        &format!("q /Fx1 Do Q {STAMP}"),
        "1 0 0 -1 0 800",
        "0 0 600 800",
        "q 200 0 0 -100 50 400 cm /Im1 Do Q",
    ))
    .await;

    assert_eq!(found.len(), 1);
    assert_eq!(bbox(&found[0]), (50.0, 300.0, 200.0, 100.0));
    assert_eq!(pixels(&found[0]), ((200, 100), 0, 255));
}

#[tokio::test]
async fn image_inside_form_is_reported_by_its_visible_part() {
    // The form shows the left half of its image, the page the lower half of the form.
    let found = images(pdf_with_form(
        &format!("q 0 0 600 100 re W n /Fx1 Do Q {STAMP}"),
        "200 0 0 100 50 50",
        "0 0 0.5 1",
        "/Im1 Do",
    ))
    .await;

    assert_eq!(found.len(), 1);
    assert_eq!(bbox(&found[0]), (50.0, 700.0, 100.0, 50.0));
}

#[tokio::test]
async fn page_background_inside_form_is_left_out() {
    let found = images(pdf(&format!("q /Fx1 Do Q {STAMP}"), "600 0 0 800 0 0")).await;
    assert!(found.is_empty(), "{found:?}");
}
