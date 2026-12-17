"""Render one JPEG per PDF page using pypdfium2 and Pillow."""
import argparse
from pathlib import Path

import pypdfium2 as pdfium


def render_pages(source, prefix, dpi):
    paths = []
    with pdfium.PdfDocument(source) as pdf:
        digits = len(str(len(pdf)))
        for number, page in enumerate(pdf, 1):
            path = Path(f"{prefix}-{number:0{digits}d}.jpg")
            try:
                bitmap = page.render(scale=dpi / 72)
                bitmap.to_pil().convert("RGB").save(path, quality=90)
                bitmap.close()
                paths.append(path)
            finally:
                page.close()
    return paths


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source")
    parser.add_argument("prefix")
    parser.add_argument("--dpi", type=int, default=150)
    args = parser.parse_args()
    for path in render_pages(args.source, args.prefix, args.dpi):
        print(path.resolve())
