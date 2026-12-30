# /// script
# requires-python = ">=3.12"
# dependencies = ["pillow==12.3.0"]
# ///
"""aunのアイコンを描く。直したら、`uv run windows/src/icons/draw.py`で作り直す。

どの大きさも、縮めずに画素に合わせて描く。字の形は、Windows 11に入っているNoto Sans JP（OFL）を使う。
"""

import io
import struct
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

HERE = Path(__file__).parent
ENTRY = HERE.parents[1] / "entry" / "src"
FONT = "C:/Windows/Fonts/NotoSansJP-VF.ttf"
FINE = 32
BLACK = (0, 0, 0)
WHITE = (255, 255, 255)
# 大きさごとの、顔の直径、顔の間、閉じた口の太さ。
FACES = {
    16: (6, 2, 2),
    20: (8, 2, 2),
    24: (10, 2, 2),
    32: (12, 2, 2),
    40: (16, 2, 2),
    48: (18, 4, 2),
    256: (100, 16, 12),
}


def box(size: int, inset: int) -> Image.Image:
    fine = Image.new("L", (size * FINE, size * FINE))
    end = (size - inset) * FINE - 1
    radius = (max(1.5, size * 0.14) - inset) * FINE
    ImageDraw.Draw(fine).rounded_rectangle((inset * FINE, inset * FINE, end, end), radius, 255)
    return fine.resize((size, size), Image.BOX)


def face(diameter: int, mouth: int | None) -> Image.Image:
    """`mouth`は閉じた口の太さ。`None`なら、口を開けた「阿」。"""
    side = diameter * FINE
    drawn = Image.new("L", (side, side))
    draw = ImageDraw.Draw(drawn)
    draw.ellipse((0, 0, side - 1, side - 1), 255)
    if mouth is None:
        draw.polygon([(side * 0.4, side / 2), (side * 1.02, -side * 0.05), (side * 1.02, side * 1.05)], 0)
    else:
        half = mouth * FINE / 2
        draw.rectangle((0, side / 2 - half, round(diameter * 0.6) * FINE - 1, side / 2 + half - 1), 0)
    return drawn


def faces(size: int) -> Image.Image:
    diameter, gap, mouth = FACES[size]
    fine = Image.new("L", (size * FINE, size * FINE))
    left = (size - 2 * diameter - gap) * FINE // 2
    top = (size - diameter) * FINE // 2
    fine.paste(face(diameter, None), (left, top))
    fine.paste(face(diameter, mouth), (left + (diameter + gap) * FINE, top))
    return fine.resize((size, size), Image.BOX)


def letter(text: str, size: int) -> Image.Image:
    font = ImageFont.truetype(FONT, 1400)
    font.set_variation_by_axes([500])
    ink = Image.new("L", (2400, 2400))
    ImageDraw.Draw(ink).text((500, 300), text, 255, font)
    ink = ink.crop(ink.getbbox())
    height = round(size * 0.75)
    width = round(height * ink.width / ink.height)
    drawn = Image.new("L", (size, size))
    drawn.paste(ink.resize((width, height), Image.BOX), ((size - width) // 2, (size - height) // 2))
    return drawn


def filled(mask: Image.Image, color: tuple[int, int, int]) -> Image.Image:
    image = Image.new("RGBA", mask.size, color)
    image.putalpha(mask)
    return image


def brand(size: int) -> Image.Image:
    """Microsoftの指針に合わせ、白い箱に黒で描き、半透明の黒で縁取る。"""
    border = filled(box(size, 0).point(lambda alpha: alpha // 2), BLACK)
    image = Image.alpha_composite(border, filled(box(size, 1), WHITE))
    return Image.alpha_composite(image, filled(faces(size), BLACK))


def bitmap(image: Image.Image) -> bytes:
    size = image.width
    header = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    pixels = image.transpose(Image.FLIP_TOP_BOTTOM).tobytes("raw", "BGRA")
    return header + pixels + bytes((size + 31) // 32 * 4 * size)


def png(image: Image.Image) -> bytes:
    encoded = io.BytesIO()
    image.save(encoded, "PNG", optimize=True)
    return encoded.getvalue()


def save(path: Path, images: list[Image.Image]) -> None:
    bodies = [png(image) if image.width == 256 else bitmap(image) for image in images]
    offset = 6 + 16 * len(images)
    entries = b""
    for image, body in zip(images, bodies):
        side = image.width % 256
        entries += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(body), offset)
        offset += len(body)
    path.write_bytes(struct.pack("<HHH", 0, 1, len(images)) + entries + b"".join(bodies))


if __name__ == "__main__":
    save(ENTRY / "aun.ico", [brand(size) for size in FACES])
    for name, text in {"on": "あ", "off": "A"}.items():
        for taskbar, color in {"light": BLACK, "dark": WHITE}.items():
            images = [filled(letter(text, size), color) for size in FACES if size <= 48]
            save(HERE / f"{name}-{taskbar}.ico", images)
