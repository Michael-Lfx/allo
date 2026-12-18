"""Fixed Excel Skill entry point. Input is one JSON line and raw XLSX bytes."""
import io
import json
import math
import os
import re
import sys


def read_only(event, args):
    if event == "open":
        _, mode, flags = args
        if (mode and set(mode) & set("wax+")) or flags & (
            os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC | os.O_APPEND
        ):
            raise PermissionError("read-only preflight")
    if event.startswith(("socket.", "subprocess.", "os.exec", "os.spawn")) or event in {
        "os.remove", "os.rename", "os.rmdir", "os.mkdir", "os.system", "os.link",
        "os.symlink", "os.truncate", "os.chmod", "os.utime", "os.startfile",
    }:
        raise PermissionError("read-only preflight")


def blocked(code, index=None):
    return {"status": "blocked", "issues": [{"code": code, "operation": index}]}


def check(operations, data):
    import openpyxl
    from openpyxl.formula import Tokenizer
    from openpyxl.utils import column_index_from_string

    book = openpyxl.load_workbook(io.BytesIO(data), keep_links=False)
    if book.security and book.security.lockStructure:
        return blocked("WORKBOOK_PROTECTED")
    for index, op in enumerate(operations):
        if not isinstance(op, dict) or op.keys() - {"type", "sheet", "cell", "value", "formula"}:
            return blocked("INVALID_OPERATION", index)
        if op.get("sheet") not in book.sheetnames:
            return blocked("UNKNOWN_SHEET", index)
        sheet = book[op["sheet"]]
        if sheet.protection.sheet:
            return blocked("SHEET_PROTECTED", index)
        address = op.get("cell", "")
        match = re.fullmatch(r"([A-Za-z]{1,3})([1-9][0-9]{0,6})", address)
        if not match or column_index_from_string(match[1]) > 16384 or int(match[2]) > 1048576:
            return blocked("INVALID_CELL", index)
        cell = sheet[address]
        if isinstance(cell, openpyxl.cell.cell.MergedCell):
            return blocked("MERGED_CELL", index)
        kind = op.get("type")
        if kind == "set_cell" and "value" in op and "formula" not in op:
            value = op["value"]
            if isinstance(value, str):
                if value.startswith("=") or len(value.encode("utf-16-le")) > 65534:
                    return blocked("INVALID_TEXT", index)
            elif not isinstance(value, (int, float)) or not math.isfinite(value) or abs(value) >= 1e15:
                return blocked("INVALID_SCALAR", index)
            cell.value = value
        elif kind == "clear_cell" and not {"value", "formula"} & op.keys():
            cell.value = None
        elif kind == "set_formula" and "value" not in op:
            formula = op.get("formula", "")
            if not formula.startswith("=") or len(formula) > 8192 or not Tokenizer(formula).items:
                return blocked("INVALID_FORMULA", index)
            cell.value = formula
        else:
            return blocked("UNSUPPORTED_OPERATION", index)
    # openpyxl does not calculate formulas. Never imply dependency safety or
    # verified cached values when the simulation only checked cell edits.
    formulas = sum(c.data_type == "f" for ws in book.worksheets for c in ws._cells.values())
    return {"status": "needs_verification" if formulas else "validated",
            "simulated": len(operations), "formula_count": formulas,
            "issues": [{"code": "FORMULAS_NOT_RECALCULATED"}] if formulas else []}


if __name__ == "__main__":
    sys.addaudithook(read_only)
    # Isolated Python (-I -B -S) skips site initialization and .pth scripts.
    sys.path.append(os.path.join(sys.prefix, "Lib", "site-packages"))
    try:
        request = json.loads(sys.stdin.buffer.readline())
        result = check(request, sys.stdin.buffer.read())
    except Exception as error:
        result = blocked(type(error).__name__)
    print(json.dumps(result))
