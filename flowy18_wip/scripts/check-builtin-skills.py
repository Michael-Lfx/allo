"""Offline Windows x64 smoke tests. Run with the managed Python, with soffice.com and Pandoc on PATH."""
import hashlib
import importlib.metadata
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import docx
import openpyxl
import pptx
from docx.oxml import parse_xml
from docx.oxml.ns import nsdecls
from openpyxl.chart import LineChart, Reference
from PIL import Image, ImageDraw, ImageFont
from pypdf import PdfReader, PdfWriter
from reportlab.pdfgen import canvas

ASSETS = Path(__file__).resolve().parents[1] / "crates/flowy-skills/assets/official"
WORK = Path(tempfile.mkdtemp(prefix="Flowy 761 中文 ")).resolve()
os.chdir(WORK)
print(WORK, flush=True)
LOG = WORK / "checks.jsonl"


def run(skill, script, *args, failure=False):
    cmd = [sys.executable, "-B", str(ASSETS / skill / "scripts" / script), *map(str, args)]
    start = time.monotonic()
    result = subprocess.run(cmd, capture_output=True, timeout=240, encoding="utf8", errors="replace")
    row = dict(skill=skill, script=script, args=list(map(str, args)), seconds=round(time.monotonic()-start, 2),
               code=result.returncode, stdout=result.stdout, stderr=result.stderr)
    with LOG.open("a", encoding="utf8") as log:
        log.write(json.dumps(row) + "\n")
    print(skill, script, row["seconds"], row["code"], flush=True)
    assert bool(result.returncode) == failure, row
    return result.stdout


def excel_preflight(source):
    script = (ASSETS / "excel/preflight.py").read_text(encoding="utf8")
    original = source.read_bytes()
    files = set(WORK.iterdir())

    def check(operation):
        request = json.dumps([operation]).encode() + b"\n" + original
        result = subprocess.run([sys.executable, "-I", "-B", "-S", "-c", script],
                                input=request, capture_output=True, check=True, timeout=30)
        assert source.read_bytes() == original and set(WORK.iterdir()) == files
        return json.loads(result.stdout)

    op = dict(type="set_cell", sheet="Sheet", cell="B1", value=20)
    assert check(op)["status"] == "needs_verification"
    for invalid in [dict(sheet="missing"), dict(cell="XFE1"), dict(value="=1+2"),
                    dict(command="whoami"), dict(type="save"), dict(path="other.xlsx")]:
        assert check(op | invalid)["status"] == "blocked"


def office():
    wb = openpyxl.Workbook()
    ws = wb.active
    for i in range(2):
        source = openpyxl.Workbook()
        source.active.append([i + 1, 120 * (i + 1)])
        source.save(f"{i}.xlsx")
        ws.append([c.value for c in openpyxl.load_workbook(f"{i}.xlsx").active[1]])
    ws["B3"] = "=SUM(B1:B2)"
    chart = LineChart()
    chart.add_data(Reference(ws, min_col=2, min_row=1, max_row=2))
    ws.add_chart(chart, "D1")
    wb.save("销售 原.xlsx")
    excel_preflight(Path("销售 原.xlsx"))
    before = Path("销售 原.xlsx").read_bytes()
    run("excel", "recalc.py", "销售 原.xlsx", "final.xlsx")
    assert Path("销售 原.xlsx").read_bytes() == before
    assert openpyxl.load_workbook("final.xlsx", data_only=True).active["B3"].value == 360
    doc = docx.Document()
    doc.add_heading("调研报告", 0)
    doc.add_table(1, 1).cell(0, 0).text = "销售额 360"
    doc.add_picture("poster.png", width=docx.shared.Inches(2))
    p = doc.add_paragraph("决策 ")
    p._p.append(parse_xml(f'<w:ins {nsdecls("w")} w:id="1" w:author="Reviewer"><w:r><w:t>已确认</w:t></w:r></w:ins>'))
    doc.save("report.docx")
    subprocess.run(["pandoc", "--track-changes=accept", "report.docx", "-o", "report.md"], check=True)
    assert "已确认" in Path("report.md").read_text(encoding="utf8")
    run("docx", "accept_changes.py", "report.docx", "accepted.docx")
    accepted = docx.Document("accepted.docx")
    assert "已确认" in accepted.paragraphs[-1].text and accepted.inline_shapes and accepted.tables
    run("docx", "convert.py", "accepted.docx", "report.pdf")
    run("docx", "pages.py", "report.pdf", "word", "--mode", "all")
    assert (WORK / "word/page-000001.png").is_file()
    deck = pptx.Presentation()
    for i in range(10):
        slide = deck.slides.add_slide(deck.slide_layouts[5])
        slide.shapes.title.text = f"Sales {i + 1}"
        slide.shapes.title.text_frame.paragraphs[0].font.color.rgb = pptx.dml.color.RGBColor.from_string("2D8B8B")
        slide.shapes.add_picture("poster.png", pptx.util.Inches(2), pptx.util.Inches(2), height=pptx.util.Inches(3))
    deck.save("slides.pptx")
    run("pptx", "thumbnail.py", "slides.pptx", "thumb")
    assert list(WORK.glob("thumb*.jpg"))
    run("pptx", "convert.py", "slides.pptx", "deck.pdf")
    run("pptx", "pages.py", "deck.pdf", "deck", "--mode", "all")
    assert len(list(Path("deck").glob("*.png"))) == 10


def scan_margins():
    # Identical raster body, with selectable text only in the margins on pages 1-2.
    c = canvas.Canvas("margins.pdf", pagesize=(600, 800))
    for y, label, size in [(30, "Page 1 of 4", (540, 680)),
                           (770, "Contract archive", (540, 680)),
                           (400, "Amount USD 360", (540, 680)),
                           (30, "Page 4 of 4", (40, 50))]:
        c.drawImage("poster.png", 30, 60, *size)
        c.drawString(220, y, label)
        c.showPage()
    c.save()
    for skill in ("pdf", "docx", "pptx"):
        folder = Path("margins-" + skill)
        run(skill, "pages.py", "margins.pdf", folder, "--mode", "mixed", "--dpi", "72")
        rows = [json.loads(line) for line in (folder / "pages.jsonl").read_text().splitlines()]
        assert [row["has_text"] for row in rows] == [False, False, True, True], rows
        assert (folder / "page-000001.txt").read_text() == "Page 1 of 4"
        for row in rows[:2]:
            assert row["visual_check"] == "pending"
            assert hashlib.sha256((folder / row["preview"]).read_bytes()).hexdigest() == row["preview_sha256"]
        assert all("preview" not in row for row in rows[2:])


def pdf():
    c = canvas.Canvas("contract.pdf")
    for n in range(1, 13):
        if n == 2:
            c.drawImage("poster.png", 10, 10, 160, 200)
        else:
            c.drawString(50, 700, f"Invoice page {n}")
        if n == 1:
            c.acroForm.textfield(name="amount", x=100, y=500)
        c.showPage()
    c.save()
    run("pdf", "pages.py", "contract.pdf", "mixed", "--images")
    rows = [json.loads(line) for line in Path("mixed/pages.jsonl").read_text().splitlines()]
    assert [r["page"] for r in rows] == list(range(1, 13))
    assert [r["page"] for r in rows if not r["has_text"]] == [2]
    assert rows[1]["preview_sha256"] == hashlib.sha256(Path("mixed/page-000002.png").read_bytes()).hexdigest()
    assert rows[1]["images"] and Path("mixed/page-000002.png").exists()
    run("pdf", "pages.py", "contract.pdf", "range", "--first", "10", "--last", "11", "--mode", "all")
    assert len(list(Path("range").glob("*.png"))) == 2
    Path("corrupt.pdf").write_bytes(b"broken")
    run("pdf", "pages.py", "corrupt.pdf", "broken", failure=True)
    run("pdf", "extract_form_field_info.py", "contract.pdf", "fields.json")
    fields = json.loads(Path("fields.json").read_text())
    fields[0]["value"] = "360"
    Path("data.json").write_text(json.dumps(fields))
    run("pdf", "fill_fillable_fields.py", "contract.pdf", "data.json", "filled.pdf")
    assert PdfReader("filled.pdf").get_fields()["amount"]["/V"] == "360"
    writer = PdfWriter()
    writer.append("contract.pdf", pages=(0, 1))
    writer.append("filled.pdf", pages=(10, 12))
    writer.write("combined.pdf")
    assert "page 12" in PdfReader("combined.pdf").pages[-1].extract_text()


def design():
    theme = (ASSETS / "theme-factory/themes/ocean-depths.md").read_text(encoding="utf8")
    assert "#1a2332" in theme and "#2d8b8b" in theme
    poster = Image.new("RGB", (800, 1000), "#1a2332")
    font = ImageFont.truetype(str(ASSETS / "canvas-design/canvas-fonts/WorkSans-Regular.ttf"), 68)
    ImageDraw.Draw(poster).text((44, 80), "Sales / 360", font=font, fill="#f1faee")
    poster.save("poster.png")
    assert Image.open("poster.png").size == (800, 1000)
    for skill in ["doc-coauthoring", "internal-comms", "frontend-design"]:
        text = (ASSETS / skill / "SKILL.md").read_text(encoding="utf8")
        assert f"name: {skill}" in text and len(text) > 250
    cases = {
        "doc-coauthoring": ("提纲为目标、范围和交付。确认原句「本期仅覆盖销售报表」。上线日期未定。请整理为方案。", "保留确认原句，单列未决日期"),
        "internal-comms": ("销售额为 360，报表已完成。风险是数据延迟，下一步核对来源。请写周报。", "区分进展、风险、下一步，无虚构增长率"),
        "frontend-design": ("请用独立 HTML 和 CSS 制作销售看板，突出 360，适配 375 和 1280 像素。", "离线打开，宽窄屏无水平溢出，可键盘操作"),
    }
    for skill, (prompt, expected) in cases.items():
        Path(skill + ".md").write_text(f"{prompt}\n\n验收要求：{expected}", encoding="utf8")
    print("Design fixtures ready. Writing and web quality still require human or model review.", flush=True)


def legacy():
    for skill, modern, old in [("docx","accepted.docx","doc"), ("pptx","slides.pptx","ppt"), ("excel","final.xlsx","xls")]:
        profile = (WORK / ("profile-" + old)).as_uri()
        subprocess.run(["soffice.com", "-env:UserInstallation=" + profile, "--headless", "--convert-to",
                        old, "--outdir", str(WORK), modern], check=True, timeout=150)
        run(skill, "convert.py", Path(modern).with_suffix("." + old), "legacy-" + modern)
    assert "已确认" in docx.Document("legacy-accepted.docx").paragraphs[-1].text
    assert len(pptx.Presentation("legacy-slides.pptx").slides) == 10
    assert openpyxl.load_workbook("legacy-final.xlsx", data_only=True).active["B3"].value == 360


def native_path(path):
    if os.name != "nt":
        return path
    absolute = os.path.abspath(path)
    if absolute.startswith("\\\\?\\"):
        return Path(absolute)
    if absolute.startswith("\\\\"):
        return Path("\\\\?\\UNC\\" + absolute[2:])
    return Path("\\\\?\\" + absolute)


def extra_checks():
    deep = Path(*(["长路径 folder " + "x" * 30] * 7))
    run("pdf", "pages.py", "contract.pdf", deep, "--first", "2", "--last", "2")
    assert (native_path(deep) / "page-000002.png").exists()
    run("pdf", "pages.py", "contract.pdf", "mixed", failure=True)
    book = openpyxl.Workbook()
    book.active["A1"] = "=1/0"
    book.save("errors.xlsx")
    result = run("excel", "recalc.py", "errors.xlsx", "checked.xlsx", failure=True)
    assert json.loads(result)["status"] == "formula_errors" and "A1" in result


if __name__ == "__main__":
    print(sys.version, flush=True)
    versions = {p: importlib.metadata.version(p) for p in [
        "pypdfium2", "pypdf", "pillow", "python-docx", "python-pptx", "openpyxl", "reportlab"]}
    versions["python"] = sys.version
    for tool in ["pandoc", "soffice.com"]:
        versions[tool] = subprocess.check_output([tool, "--version"], timeout=90, encoding="utf8").splitlines()[0]
    Path("versions.json").write_text(json.dumps(versions, indent=2))
    design()
    scan_margins()
    pdf()
    office()
    extra_checks()
    legacy()
    print("PASS", WORK, flush=True)
