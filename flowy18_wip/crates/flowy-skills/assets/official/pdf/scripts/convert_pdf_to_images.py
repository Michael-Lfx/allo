import os
import sys

import pypdfium2 as pdfium


def convert(pdf_path, output_dir, max_dim=1000):
    os.makedirs(output_dir, exist_ok=True)
    with pdfium.PdfDocument(pdf_path) as pdf:
        for number, page in enumerate(pdf, 1):
            try:
                scale = min(200 / 72, max_dim / max(page.get_size()))
                bitmap = page.render(scale=scale)
                image = bitmap.to_pil()
                image_path = os.path.join(output_dir, f"page_{number}.png")
                image.save(image_path)
                print(f"Saved page {number} as {image_path} (size: {image.size})")
                bitmap.close()
            finally:
                page.close()
        print(f"Converted {len(pdf)} pages to PNG images")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        print("Usage: convert_pdf_to_images.py [input pdf] [output directory]")
        sys.exit(1)
    pdf_path = sys.argv[1]
    output_directory = sys.argv[2]
    convert(pdf_path, output_directory)
