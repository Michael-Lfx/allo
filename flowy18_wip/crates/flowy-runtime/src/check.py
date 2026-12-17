"""Run with the isolated interpreter, outside its installation directory."""
import ctypes
import importlib
from pathlib import Path
import sys

for name in (
    "numpy pandas matplotlib openpyxl xlsxwriter docx pptx lxml.etree pypdf "
    "pdfplumber reportlab PIL.Image requests bs4 yaml defusedxml markitdown "
    "pypdfium2 onnxruntime"
).split():
    importlib.import_module(name)

kernel = ctypes.WinDLL("kernel32")
kernel.GetModuleHandleW.restype = ctypes.c_void_p
kernel.GetModuleFileNameW.argtypes = [ctypes.c_void_p, ctypes.c_wchar_p, ctypes.c_uint]
for dll in ("msvcp140.dll", "msvcp140_1.dll"):
    loaded = ctypes.create_unicode_buffer(32768)
    handle = kernel.GetModuleHandleW(dll)
    if not handle or not kernel.GetModuleFileNameW(handle, loaded, len(loaded)):
        raise RuntimeError(dll)
    if not Path(loaded.value).samefile(Path(sys.executable).with_name(dll)):
        raise RuntimeError("unexpected runtime location")
