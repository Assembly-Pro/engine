"""One frame: python render.py --time 0.5 --out f.png (a box that slides, a title that fades in, a blurred glow)"""
import argparse

from PIL import Image, ImageDraw, ImageFilter, ImageFont

W, H = 320, 180


def render(t):
    frame = Image.new("RGBA", (W, H), (16, 24, 32, 255))
    glow = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    ImageDraw.Draw(glow).ellipse([120, 60, 200, 140], fill=(255, 106, 61, 120))
    frame = Image.alpha_composite(frame, glow.filter(ImageFilter.GaussianBlur(12)))
    d = ImageDraw.Draw(frame)
    d.rectangle([20 + 200 * t, 120, 80 + 200 * t, 150], fill=(255, 106, 61))
    title = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    ImageDraw.Draw(title).text((20, 20), "Hello", font=ImageFont.load_default(24), fill=(255, 255, 255, 255))
    a = title.getchannel("A").point(lambda v: int(v * min(1, t * 2)))
    title.putalpha(a)
    frame.alpha_composite(title)
    return frame.convert("RGB")


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--time", type=float, required=True)
    ap.add_argument("--out", required=True)
    a = ap.parse_args()
    render(a.time).save(a.out)
