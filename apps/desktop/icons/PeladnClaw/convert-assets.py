"""Export PeladnClaw packaging assets from user-supplied PNG and ICO sources.

Requires Pillow. PNG exports preserve transparency; ICO outputs are exact
copies of source.ico so regenerating assets preserves the supplied artwork.
"""

import json
import struct
from pathlib import Path

from PIL import Image, ImageDraw, ImageOps

ASSETS = Path(__file__).resolve().parent
ROOT = ASSETS.parents[3]
WEB = ROOT / "ui/public/brand/PeladnClaw"


def square(source: Image.Image, size: int) -> Image.Image:
    """Contain the source without stretching or adding an opaque background."""
    canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    fitted = ImageOps.contain(source, (size, size), Image.Resampling.LANCZOS)
    canvas.alpha_composite(fitted, ((size - fitted.width) // 2, (size - fitted.height) // 2))
    return canvas


def main() -> None:
    WEB.mkdir(parents=True, exist_ok=True)
    with Image.open(ASSETS / "source.png") as original:
        source = original.convert("RGBA")
    master = square(source, 1024)
    master.save(ASSETS / "icon.png")
    for filename, size in [("32x32.png", 32), ("64x64.png", 64), ("128x128.png", 128), ("128x128@2x.png", 256)]:
        square(source, size).save(ASSETS / filename)
    supplied_ico = (ASSETS / "source.ico").read_bytes()
    with Image.open(ASSETS / "source.ico") as icon:
        icon_sizes = sorted(icon.ico.sizes())
        for size in icon_sizes:
            assert icon.ico.getimage(size).size == size
    for destination in [ASSETS / "icon.ico", ASSETS / "nsis-installer.ico", WEB / "favicon.ico"]:
        destination.write_bytes(supplied_ico)
    master.save(ASSETS / "icon.icns", format="ICNS")
    for filename, width, height, mark_size in [("nsis-sidebar.bmp", 164, 314, 140), ("nsis-header.bmp", 150, 57, 49)]:
        canvas = Image.new("RGB", (width, height), "black")
        mark = square(source, mark_size)
        canvas.paste(mark, ((width - mark_size) // 2, (height - mark_size) // 2), mark)
        canvas.save(ASSETS / filename, format="BMP")
    for filename, size in [("logo.png", 512), ("icon-180.png", 180), ("icon-192.png", 192), ("icon-512.png", 512)]:
        square(source, size).save(WEB / filename)
    manifest = {
        "name": "Peladn Claw",
        "short_name": "Peladn Claw",
        "description": "Peladn Claw WebUI for mobile and desktop browsers.",
        "start_url": "../../",
        "scope": "../../",
        "display": "standalone",
        "orientation": "portrait",
        "background_color": "#000000",
        "theme_color": "#F05A19",
        "icons": [
            {"src": "./icon-192.png", "sizes": "192x192", "type": "image/png"},
            {"src": "./icon-512.png", "sizes": "512x512", "type": "image/png"},
        ],
    }
    (WEB / "manifest.webmanifest").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    previews = [
        ("App icon (256 px)", square(source, 256)),
        ("App icon (64 px)", square(source, 64)),
        ("NSIS sidebar (164 x 314)", Image.open(ASSETS / "nsis-sidebar.bmp").convert("RGBA")),
        ("NSIS header (150 x 57)", Image.open(ASSETS / "nsis-header.bmp").convert("RGBA")),
    ]
    sheet = Image.new("RGB", (1000, 440), "#e8e8e8")
    draw = ImageDraw.Draw(sheet)
    for (label, preview), x in zip(previews, [24, 320, 490, 720], strict=True):
        draw.text((x, 22), label, fill="#111111")
        sheet.paste(preview, (x, 64), preview)
    draw.text((24, 392), f"PNG source: {source.width} x {source.height}; alpha preserved. ICO: supplied original, copied without re-encoding.", fill="#111111")
    sheet.save(ASSETS / "preview.png")
    for filename, size in [("nsis-sidebar.bmp", (164, 314)), ("nsis-header.bmp", (150, 57))]:
        data = (ASSETS / filename).read_bytes()
        assert data[:2] == b"BM"
        assert struct.unpack_from("<ii", data, 18) == size
        assert struct.unpack_from("<H", data, 28)[0] == 24
        assert struct.unpack_from("<I", data, 30)[0] == 0
    with Image.open(ASSETS / "icon.ico") as icon:
        assert icon.ico.sizes() == set(icon_sizes)
        for size in icon_sizes:
            assert icon.ico.getimage(size).size == size
    for path in [ASSETS / "icon.ico", ASSETS / "nsis-installer.ico", WEB / "favicon.ico"]:
        assert path.read_bytes() == supplied_ico
    with Image.open(ASSETS / "icon.icns") as icon:
        icon.load()
        assert icon.size == (1024, 1024)
    for path in [*ASSETS.glob("*.png"), *WEB.glob("*.png")]:
        with Image.open(path) as item:
            item.verify()
    print(json.dumps({"source": list(source.size), "ico_sizes": icon_sizes, "ico": "original bytes preserved", "icns": [1024, 1024], "bmp": "24-bit uncompressed", "preview": str(ASSETS / "preview.png")}, indent=2))


if __name__ == "__main__":
    main()
