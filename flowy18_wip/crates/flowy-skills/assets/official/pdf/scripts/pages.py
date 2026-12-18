"""Flowy PDFium page inspection. Files stay local. Page ranges are one-based and inclusive."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path

import pypdfium2 as pdfium


def native_path(path):
    if os.name != "nt":
        return path
    absolute = os.path.abspath(path)
    if absolute.startswith("\\\\?\\"):
        return Path(absolute)
    if absolute.startswith("\\\\"):
        return Path("\\\\?\\UNC\\" + absolute[2:])
    return Path("\\\\?\\" + absolute)


def useful(text):
    visible = [c for c in text if not c.isspace()]
    return (sum(c.isalnum() for c in visible) >= 4
            and sum(c == "\ufffd" or not c.isprintable() for c in visible) * 10 < len(visible))


def inspect(source, folder, first, last, dpi, mode, extract):
    source, folder = native_path(source), native_path(folder)
    if not 36 <= dpi <= 300:
        raise ValueError("DPI must be between 36 and 300")
    with source.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    with pdfium.PdfDocument(source) as pdf:
        end = len(pdf) if last is None else last
        if not 1 <= first <= end <= len(pdf):
            raise ValueError("Invalid page range")
        folder.mkdir(parents=True, exist_ok=False)
        print(json.dumps(dict(source=source.name, sha256=digest, total=len(pdf))))
        with (folder / "pages.jsonl").open("x", encoding="utf8") as index:
            for number in range(first, end + 1):
                page = pdf[number - 1]
                try:
                    stem = f"page-{number:06}"
                    info = dict(page=number, source_sha256=digest)
                    layer = page.get_textpage()
                    try:
                        text = layer.get_text_bounded().strip()
                    finally:
                        layer.close()
                    info["has_text"] = useful(text)
                    if text:
                        (folder / (stem + ".txt")).write_text(text, encoding="utf8")
                    if mode == "all" or not info["has_text"]:
                        width, height = page.get_size()
                        if not math.isfinite(width * height) or min(width, height) <= 0:
                            raise ValueError("Invalid page bounds")
                        scale = min(dpi / 72, 4096 / max(width, height))
                        bitmap = page.render(scale=scale)
                        try:
                            with bitmap.to_pil() as image:
                                image.save(folder / (stem + ".png"))
                        finally:
                            bitmap.close()
                        info["preview"] = stem + ".png"
                        with (folder / info["preview"]).open("rb") as preview:
                            info["preview_sha256"] = hashlib.file_digest(preview, "sha256").hexdigest()
                        info["visual_check"] = "pending"
                    if extract:
                        images = []
                        for i, obj in enumerate(page.get_objects(filter=[pdfium.raw.FPDF_PAGEOBJ_IMAGE]), 1):
                            if i > 128 or math.prod(obj.get_px_size()) > 16_000_000:
                                raise ValueError("Image budget exceeded")
                            path = folder / f"{stem}-image-{i:04}.png"
                            bitmap = obj.get_bitmap(render=True)
                            try:
                                with bitmap.to_pil() as image:
                                    image.save(path)
                            finally:
                                bitmap.close()
                            images.append(path.name)
                        info["images"] = images
                    row = json.dumps(info, ensure_ascii=False)
                    print(row)
                    index.write(row + "\n")
                finally:
                    page.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--first", type=int, default=1)
    parser.add_argument("--last", type=int)
    parser.add_argument("--dpi", type=int, default=144)
    parser.add_argument("--mode", choices=["all", "mixed"], default="mixed")
    parser.add_argument("--images", action="store_true")
    args = parser.parse_args()
    inspect(args.source, args.folder, args.first, args.last, args.dpi, args.mode, args.images)
