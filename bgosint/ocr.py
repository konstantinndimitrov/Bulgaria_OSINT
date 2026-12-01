"""Текст от документи: PDF с текстов слой директно, сканирани страници и снимки през OCR (Tesseract, български + английски).

Езиковите модели (bul, eng) се свалят веднъж в data/tessdata от официалното хранилище tesseract-ocr/tessdata_fast.
"""
import io
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

from . import net

TESSDATA = Path(os.environ.get("BGOSINT_TESSDATA", "data/tessdata"))
MODEL_URL = "https://github.com/tesseract-ocr/tessdata_fast/raw/main/{}.traineddata"
LANGS = ("bul", "eng")
MAX_OCR_PAGES = 60          # сканиран документ над това се обработва частично (и се казва)
MIN_TEXT = 25               # страница с по-малко знаци се счита за сканирана
IMAGE_EXT = (".png", ".jpg", ".jpeg", ".tif", ".tiff", ".bmp", ".webp")


def tesseract():
    exe = os.environ.get("BGOSINT_TESSERACT") or shutil.which("tesseract")
    default = Path(r"C:\Program Files\Tesseract-OCR\tesseract.exe")
    return exe or (str(default) if default.exists() else None)


def ensure_models():
    TESSDATA.mkdir(parents=True, exist_ok=True)
    for lang in LANGS:
        f = TESSDATA / f"{lang}.traineddata"
        if not f.exists():
            net.download(MODEL_URL.format(lang), f)


def ocr_image(img, psm=None):
    """img: PIL.Image -> текст."""
    exe = tesseract()
    if not exe:
        raise RuntimeError("Tesseract не е инсталиран (winget install UB-Mannheim.TesseractOCR)")
    ensure_models()
    with tempfile.TemporaryDirectory() as tmp:
        p = Path(tmp) / "page.png"
        img.convert("L").save(p)
        r = subprocess.run([exe, str(p), "stdout", "-l", "+".join(LANGS), "--tessdata-dir", str(TESSDATA.resolve())] + (["--psm", psm] if psm else []),
                           capture_output=True, timeout=300)
        if r.returncode:
            raise RuntimeError(r.stderr.decode("utf-8", "replace")[-300:])
        return r.stdout.decode("utf-8", "replace")


def extract(name, data, max_ocr=MAX_OCR_PAGES, psm=None):
    """Връща (текст, бележка). Бележката казва дали е ползван OCR и дали нещо е пропуснато."""
    low = name.lower()
    if low.endswith(IMAGE_EXT):
        from PIL import Image
        return ocr_image(Image.open(io.BytesIO(data))), "разпознат с OCR"
    if not low.endswith(".pdf"):
        return data.decode("utf-8", "replace"), ""
    import pypdfium2 as pdfium
    pdf = pdfium.PdfDocument(data)
    pages, ocred, skipped = [], 0, 0
    for i in range(len(pdf)):
        page = pdf[i]
        text = page.get_textpage().get_text_range()
        if len(text.strip()) < MIN_TEXT:
            if ocred < max_ocr and tesseract():
                text = ocr_image(page.render(scale=300 / 72).to_pil(), psm)
                ocred += 1
            else:
                skipped += 1
        pages.append(text)
    notes = []
    if ocred:
        notes.append(f"{ocred} сканирани страници разпознати с OCR")
    if skipped:
        notes.append(f"{skipped} сканирани страници без текст" + ("" if tesseract() else " (Tesseract не е инсталиран)"))
    return "\n".join(pages), "; ".join(notes)
