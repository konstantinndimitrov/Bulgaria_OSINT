//! Текст от документи (bgosint/ocr.py): PDF с текстов слой директно, сканирани страници и снимки през OCR
//! (Tesseract, български + английски). PDF се чете със същата библиотека като в Python (pdfium).
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use image::{DynamicImage, GrayImage};
use pdfium_render::prelude::*;

const MODEL_URL: &str = "https://github.com/tesseract-ocr/tessdata_fast/raw/main/";
const LANGS: [&str; 2] = ["bul", "eng"];
pub const MAX_OCR_PAGES: usize = 60; // сканиран документ над това се обработва частично (и се казва)
const MIN_TEXT: usize = 25; // страница с по-малко знаци се счита за сканирана
pub const IMAGE_EXT: [&str; 7] = [".png", ".jpg", ".jpeg", ".tif", ".tiff", ".bmp", ".webp"];

pub fn tesseract() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("BGOSINT_TESSERACT") {
        return Some(PathBuf::from(p));
    }
    let on_path = std::env::var_os("PATH")
        .and_then(|paths| std::env::split_paths(&paths).map(|d| d.join("tesseract.exe")).find(|p| p.is_file()));
    on_path.or_else(|| Some(PathBuf::from(r"C:\Program Files\Tesseract-OCR\tesseract.exe")).filter(|p| p.is_file()))
}

fn tessdata() -> PathBuf {
    PathBuf::from(std::env::var("BGOSINT_TESSDATA").unwrap_or_else(|_| "data/tessdata".into()))
}

fn ensure_models() -> Result<()> {
    let dir = tessdata();
    std::fs::create_dir_all(&dir)?;
    for lang in LANGS {
        let f = dir.join(format!("{lang}.traineddata"));
        if !f.exists() {
            let body = crate::net::get(&format!("{MODEL_URL}{lang}.traineddata"), Duration::from_secs(600))?;
            let part = f.with_extension("part");
            std::fs::write(&part, body)?;
            std::fs::rename(part, f)?;
        }
    }
    Ok(())
}

/// Сива скала като Image.convert("L") в PIL (ITU-R 601-2), за да получи Tesseract същите пиксели.
fn gray(img: &DynamicImage) -> GrayImage {
    let rgb = img.to_rgb8();
    GrayImage::from_fn(rgb.width(), rgb.height(), |x, y| {
        let p = rgb.get_pixel(x, y).0;
        let l = (p[0] as u32 * 19595 + p[1] as u32 * 38470 + p[2] as u32 * 7471 + 0x8000) >> 16;
        image::Luma([l as u8])
    })
}

fn ocr_image(img: &DynamicImage, psm: Option<&str>) -> Result<String> {
    let exe = tesseract().ok_or_else(|| anyhow!("Tesseract не е инсталиран (winget install UB-Mannheim.TesseractOCR)"))?;
    ensure_models()?;
    let dir = tempfile::tempdir()?;
    let page = dir.path().join("page.png");
    gray(img).save(&page)?;
    let data = std::fs::canonicalize(tessdata())?;
    let mut cmd = Command::new(exe);
    cmd.arg(&page).arg("stdout").args(["-l", &LANGS.join("+")]).arg("--tessdata-dir").arg(strip_unc(&data));
    if let Some(p) = psm {
        cmd.args(["--psm", p]);
    }
    let out = cmd.output().context("стартиране на Tesseract")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: String = err.chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
        bail!("{tail}");
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// canonicalize на Windows дава \\?\C:\..., което Tesseract не приема.
fn strip_unc(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\").to_string())
}

/// pdfium.dll: BGOSINT_PDFIUM, до програмата или (при разработка) от Python пакета pypdfium2.
static PDFIUM: LazyLock<Result<Pdfium, String>> = LazyLock::new(|| {
    let candidates: Vec<PathBuf> = [
        std::env::var("BGOSINT_PDFIUM").ok().map(PathBuf::from),
        std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("pdfium.dll"))),
        Some(PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../.venv/Lib/site-packages/pypdfium2_raw/pdfium.dll"))),
    ]
    .into_iter()
    .flatten()
    .collect();
    let path = candidates.iter().find(|p| p.is_file()).ok_or("няма pdfium.dll (задайте BGOSINT_PDFIUM)")?;
    Pdfium::bind_to_library(path).map(Pdfium::new).map_err(|e| format!("pdfium.dll: {e}"))
});

/// (текст, бележка). Бележката казва дали е ползван OCR и дали нещо е пропуснато.
pub fn extract(name: &str, data: &[u8], max_ocr: usize, psm: Option<&str>) -> Result<(String, String)> {
    let low = name.to_lowercase();
    if IMAGE_EXT.iter().any(|e| low.ends_with(e)) {
        let img = image::load_from_memory(data)?;
        return Ok((ocr_image(&img, psm)?, "разпознат с OCR".into()));
    }
    if !low.ends_with(".pdf") {
        return Ok((String::from_utf8_lossy(data).into_owned(), String::new()));
    }
    let pdfium = PDFIUM.as_ref().map_err(|e| anyhow!("{e}"))?;
    let doc = pdfium.load_pdf_from_byte_slice(data, None)?;
    let (mut pages, mut ocred, mut skipped) = (vec![], 0, 0);
    let has_ocr = tesseract().is_some();
    for page in doc.pages().iter() {
        let mut text = page.text()?.all();
        if text.trim().chars().count() < MIN_TEXT {
            if ocred < max_ocr && has_ocr {
                let img = page.render_with_config(&PdfRenderConfig::new().scale_page_by_factor(300.0 / 72.0))?.as_image();
                text = ocr_image(&img, psm)?;
                ocred += 1;
            } else {
                skipped += 1;
            }
        }
        pages.push(text);
    }
    let mut notes = vec![];
    if ocred > 0 {
        notes.push(format!("{ocred} сканирани страници разпознати с OCR"));
    }
    if skipped > 0 {
        notes.push(format!("{skipped} сканирани страници без текст{}", if has_ocr { "" } else { " (Tesseract не е инсталиран)" }));
    }
    Ok((pages.join("\n"), notes.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_scanned_pdf() {
        assert_eq!(extract("a.txt", "ЕИК 206111111".as_bytes(), 1, None).unwrap().0, "ЕИК 206111111");
        // PDF с текстов слой, създаден от pdfium
        let pdfium = PDFIUM.as_ref().unwrap();
        let mut doc = pdfium.create_new_pdf().unwrap();
        let font = doc.fonts_mut().load_true_type_from_file(r"C:\Windows\Fonts\arial.ttf", true).unwrap();
        let mut page = doc.pages_mut().create_page_at_end(PdfPagePaperSize::a4()).unwrap();
        page.objects_mut()
            .create_text_object(PdfPoints::new(60.0), PdfPoints::new(700.0), "Договор с АЛФА ТЕСТ ЕООД, ЕИК 206111111", font, PdfPoints::new(20.0))
            .unwrap();
        let img = page.render_with_config(&PdfRenderConfig::new().scale_page_by_factor(200.0 / 72.0)).unwrap().as_image();
        let (text, note) = extract("doc.pdf", &doc.save_to_bytes().unwrap(), 5, None).unwrap();
        assert!(text.contains("ЕИК 206111111") && note.is_empty(), "{text} / {note}");
        if tesseract().is_none() {
            return; // като skipif в Python теста
        }
        // снимка (сканирано): през OCR
        let mut png = std::io::Cursor::new(vec![]);
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let (text, note) = extract("scan.png", png.get_ref(), 5, None).unwrap();
        assert!(text.contains("206111111") && note.contains("OCR"), "{text} / {note}");
    }
}
