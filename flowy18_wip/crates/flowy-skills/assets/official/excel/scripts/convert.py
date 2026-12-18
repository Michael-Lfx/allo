"""Flowy: convert a private copy in an isolated LibreOffice profile."""
import argparse
import shutil
import tempfile
import zipfile
from pathlib import Path

from office.soffice import run_soffice


def convert(source, target):
    pair = (source.suffix.lower(), target.suffix.lower())
    if pair not in {(".doc", ".docx"), (".ppt", ".pptx"), (".xls", ".xlsx"),
                    (".docx", ".pdf"), (".pptx", ".pdf"), (".xlsx", ".pdf")}:
        raise ValueError("Unsupported conversion")
    if target.exists():
        raise FileExistsError(target)
    with tempfile.TemporaryDirectory() as work:
        folder = Path(work)
        copy = folder / ("input" + pair[0])
        shutil.copyfile(source, copy)
        run_soffice(["--headless", "--norestore", "--convert-to", pair[1][1:],
                     "--outdir", str(folder), str(copy)], check=True, timeout=150)
        result = copy.with_suffix(pair[1])
        if pair[1] == ".pdf":
            with result.open("rb") as pdf:
                if pdf.read(5) != b"%PDF-":
                    raise ValueError("Invalid PDF")
        else:
            with zipfile.ZipFile(result) as archive:
                if "[Content_Types].xml" not in archive.namelist() or archive.testzip():
                    raise ValueError("Invalid Office file")
        target.parent.mkdir(parents=True, exist_ok=True)
        with result.open("rb") as src, target.open("xb") as dst:
            shutil.copyfileobj(src, dst)
    print(target.resolve())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("target", type=Path)
    args = parser.parse_args()
    convert(args.source, args.target)
