"""Writes the macOS menu bar icon, icons/tray-template.png, from the featherbit mark.

macOS draws a menu bar icon from its alpha channel alone and picks the colour itself (white on a dark
bar, black on a light one), so this file is the mark's outline in black with the vein cut out as a
transparent line: without the cut the shape is a blob at 18 points. The image is cropped to the mark,
not padded to a square, because the menu bar scales an icon by its height.

Usage: python3 dev/tray_template.py <featherbit-mark.png> <out.png>
"""

import sys

from PIL import Image, ImageChops, ImageFilter

# The mark is 511 x 853. Every number below is in its pixels.
MARK_SIZE = (511, 853)
# Where the vein runs through the body. Below it the vein becomes the stem, which stays solid.
VEIN_BOX = (150, 170, 400, 560)
# The vein and the outline strokes are the only pixels this dark.
VEIN_LUMINANCE = 80
# How far the cut is widened, so that it survives the scale down to 18 points.
VEIN_WIDEN = 9
# Height of the written image: 18 points at 4x.
OUT_HEIGHT = 72
# Clear space around the mark, as a share of its height.
PADDING = 0.04


def template(mark: Image.Image) -> Image.Image:
    mark = mark.convert("RGBA")
    if mark.size != MARK_SIZE:
        raise SystemExit(f"expected a {MARK_SIZE[0]} x {MARK_SIZE[1]} mark, got {mark.size[0]} x {mark.size[1]}")
    alpha = mark.getchannel("A")
    dark = mark.convert("L").point(lambda v: 255 if v < VEIN_LUMINANCE else 0)
    solid = alpha.point(lambda v: 255 if v > 128 else 0)
    box = Image.new("L", mark.size, 0)
    box.paste(255, VEIN_BOX)
    vein = ImageChops.multiply(ImageChops.multiply(dark, solid), box)
    vein = vein.filter(ImageFilter.MaxFilter(VEIN_WIDEN)).filter(ImageFilter.GaussianBlur(1.5))
    shape = ImageChops.subtract(alpha, vein)

    black = Image.new("L", mark.size, 0)
    image = Image.merge("RGBA", (black, black, black, shape))
    image = image.crop(image.getbbox())
    pad = round(image.height * PADDING)
    padded = Image.new("RGBA", (image.width + 2 * pad, image.height + 2 * pad), (0, 0, 0, 0))
    padded.paste(image, (pad, pad))
    width = round(padded.width * OUT_HEIGHT / padded.height)
    return padded.resize((width, OUT_HEIGHT), Image.LANCZOS)


def main() -> None:
    if len(sys.argv) != 3:
        raise SystemExit("usage: tray_template.py <featherbit-mark.png> <out.png>")
    # No timestamps or text chunks, so a rerun from the same input gives the same bytes.
    template(Image.open(sys.argv[1])).save(sys.argv[2], optimize=True)


if __name__ == "__main__":
    main()
