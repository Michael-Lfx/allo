"""Flowy adaptation of Anthropic accept_changes. Verify the copy before publishing."""
import argparse
import shutil
import tempfile
import zipfile
from pathlib import Path

from defusedxml import ElementTree
from office.soffice import run_soffice

MACRO = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE script:module PUBLIC "-//OpenOffice.org//DTD OfficeDocument 1.0//EN" "module.dtd">
<script:module xmlns:script="http://openoffice.org/2000/script" script:name="Module1" script:language="StarBasic">
    Sub AcceptAllTrackedChanges()
        Dim document As Object
        Dim dispatcher As Object

        document = ThisComponent.CurrentController.Frame
        dispatcher = createUnoService("com.sun.star.frame.DispatchHelper")

        dispatcher.executeDispatch(document, ".uno:AcceptAllTrackedChanges", "", 0, Array())
        ThisComponent.store()
        ThisComponent.close(True)
    End Sub
</script:module>"""


def accept(source, target):
    if source.suffix.lower() != ".docx" or target.suffix.lower() != ".docx":
        raise ValueError("Expected DOCX source and target")
    if target.exists():
        raise FileExistsError(target)
    with tempfile.TemporaryDirectory() as work:
        profile = Path(work) / "profile"
        copy = Path(work) / "copy.docx"
        shutil.copyfile(source, copy)
        profile.mkdir()
        flags = ["--headless", "--norestore", "-env:UserInstallation=" + profile.as_uri()]
        run_soffice([*flags, "--terminate_after_init"], check=True, timeout=90)
        (profile / "user/basic/Standard/Module1.xba").write_text(MACRO, encoding="utf8")
        run_soffice([*flags, "vnd.sun.star.script:Standard.Module1.AcceptAllTrackedChanges?language=Basic&location=application",
                     str(copy)], check=True, timeout=120)
        with zipfile.ZipFile(copy) as archive:
            if "word/document.xml" not in archive.namelist():
                raise ValueError("Invalid DOCX")
            for name in archive.namelist():
                if name.startswith("word/") and name.endswith(".xml"):
                    tree = ElementTree.fromstring(archive.read(name))
                    for el in tree.iter():
                        tag = el.tag.rsplit("}", 1)[-1]
                        if tag in {"ins", "del", "moveFrom", "moveTo"} or tag.endswith("PrChange"):
                            raise ValueError(f"Unresolved revision in {name}")
        target.parent.mkdir(parents=True, exist_ok=True)
        with copy.open("rb") as src, target.open("xb") as dst:
            shutil.copyfileobj(src, dst)
    print(target.resolve())


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("source", type=Path)
    parser.add_argument("target", type=Path)
    args = parser.parse_args()
    accept(args.source, args.target)
