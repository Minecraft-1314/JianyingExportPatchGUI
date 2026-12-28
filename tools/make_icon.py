"""生成剪映导出补丁的扁平应用图标。

设计：墨色底、纸白视频播放符号、单一琥珀色开锁徽章。
不使用渐变、光晕或装饰性箭头，确保 16–32px 小尺寸仍然可辨。
"""

from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
S = 2048  # 2x supersampling for clean edges

BG = (20, 23, 28, 255)
BORDER = (55, 61, 72, 255)
PAPER = (243, 239, 230, 255)
AMBER = (240, 163, 58, 255)
AMBER_HI = (255, 186, 92, 255)
INK = (27, 20, 8, 255)


def sc(v: float) -> int:
    return int(round(v * S / 1024))


def box(x0: float, y0: float, x1: float, y1: float):
    return (sc(x0), sc(y0), sc(x1), sc(y1))


def draw_icon() -> Image.Image:
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    radius = sc(220)

    # 墨色圆角底与极细内收边，仅用于和桌面背景分离。
    d.rounded_rectangle((0, 0, S - 1, S - 1), radius=radius, fill=BG)
    d.rounded_rectangle(
        box(26, 26, 998, 998), radius=sc(205), outline=BORDER, width=sc(12)
    )

    # 纸白视频框：不居中，为右下角徽章留出空间。
    d.rounded_rectangle(
        box(150, 156, 814, 594),
        radius=sc(104),
        outline=PAPER,
        width=sc(54),
    )
    d.polygon(
        [(sc(392), sc(242)), (sc(392), sc(498)), (sc(628), sc(370))],
        fill=PAPER,
    )

    # 琥珀色开锁徽章：界面里唯一的焦点色。
    cx, cy, r = 742, 754, 158
    d.ellipse(box(cx - r, cy - r, cx + r, cy + r), fill=AMBER)

    # 开锁：左侧锁梁插入锁体，右侧锁梁抬起留出缺口。
    lock_w = sc(30)
    d.arc(box(650, 570, 834, 750), start=180, end=360, fill=INK, width=lock_w)
    d.line([(sc(650), sc(650)), (sc(650), sc(710))], fill=INK, width=lock_w)
    d.line([(sc(834), sc(650)), (sc(834), sc(682))], fill=INK, width=lock_w)
    for lx, ly in ((650, 710), (834, 682)):
        d.ellipse(
            box(lx - 15, ly - 15, lx + 15, ly + 15),
            fill=INK,
        )

    # 锁体与钥匙孔。
    d.rounded_rectangle(box(622, 700, 862, 876), radius=sc(36), fill=INK)
    d.ellipse(box(724, 760, 760, 796), fill=AMBER)
    d.rounded_rectangle(box(733, 790, 751, 828), radius=sc(9), fill=AMBER)

    return img.resize((1024, 1024), Image.Resampling.LANCZOS)


def draw_preview(icon: Image.Image) -> None:
    w, h = 1200, 680
    preview = Image.new("RGB", (w, h), (14, 16, 20))
    d = ImageDraw.Draw(preview)
    try:
        large = ImageFont.truetype("C:/Windows/Fonts/segoeui.ttf", 28)
        small = ImageFont.truetype("C:/Windows/Fonts/segoeui.ttf", 17)
    except OSError:
        large = small = ImageFont.load_default()

    big = icon.resize((360, 360), Image.Resampling.LANCZOS)
    preview.paste(big, (64, 112), big)
    d.text((472, 96), "Jianying Export Patch", font=large, fill=(243, 239, 230))
    d.text((474, 142), "App icon / v1.6.0", font=small, fill=(158, 157, 151))

    d.text((474, 212), "Usage sizes", font=small, fill=(158, 157, 151))
    x = 474
    for size in (128, 64, 48, 32, 24, 16):
        pic = icon.resize((size, size), Image.Resampling.LANCZOS)
        preview.paste(pic, (x, 304 - size), pic)
        d.text((x, 326), f"{size}", font=small, fill=(105, 107, 108))
        x += size + 34

    d.text((474, 400), "Ink #14171C", font=small, fill=(243, 239, 230))
    d.text((474, 430), "Paper #F3EFE6", font=small, fill=(243, 239, 230))
    d.text((474, 460), "Amber #F0A43A", font=small, fill=(240, 163, 58))
    preview.save(ASSETS / "icon-preview.png")


def main() -> None:
    ASSETS.mkdir(exist_ok=True)
    icon = draw_icon()
    icon.save(ASSETS / "app.png")
    sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
    icon.save(ASSETS / "app.ico", format="ICO", sizes=[(s, s) for s in sizes])
    draw_preview(icon)
    print("icon written:", ASSETS / "app.png", ASSETS / "app.ico", ASSETS / "icon-preview.png")


if __name__ == "__main__":
    main()
