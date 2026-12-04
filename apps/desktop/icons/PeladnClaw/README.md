# Peladn Claw image assets

Channel identifier: `Peladn`. Display name: `Peladn Claw`.

`source.png` is the 1670 x 1670 transparent PNG supplied by the user.
The matching layered PSD remains in the original user-provided location.
PNG, ICNS, and installer BMP assets are deterministic conversions of this
high-resolution image. Transparency is preserved in PNG and ICNS exports;
installer BMPs are composited on black because BMP assets must be opaque.

`source.ico` is an unmodified copy of the user-supplied favicon.ico, containing
a transparent 128 x 128 image. `icon.ico`, `nsis-installer.ico`, and the web
`favicon.ico` are byte-for-byte copies of it, never regenerated from an old PNG.
`icon.png` is a 1024 x 1024 export. ICNS contains the platform image
representations up to 1024 pixels. NSIS uses 164 x 314 and 150 x 57 RGB,
24-bit, uncompressed BMP files.
`preview.png` shows the exported app icon and installer images.

Regenerate with `python apps/desktop/icons/PeladnClaw/convert-assets.py` after
installing Pillow. The script also writes the web assets under
`ui/public/brand/PeladnClaw/`. Update `source.png` and `source.ico` together
when new originals are supplied, then rerun the conversion.
