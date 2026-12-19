"""Pillow (PIL) frame script -> one SVG per frame, by running the project's own one-frame render script with Pillow
watched: every image keeps a list of what was drawn on it (ImageDraw rectangles, ellipses, lines, polygons, text,
other images composited or pasted at a place, with an opacity, a crop or a scale, a solid colour painted through a
drawn mask). What Pillow does that has no vector form (blur and other filters, pixel edits, composite through a
mask that is not drawn) keeps that image as pixels: a PNG next to the frames (one file per distinct picture), placed
as an <image>. So the SVG always shows the same picture as the PNG the script writes.
usage: pillow_svg.py <render_script.py> <out_dir> <fps> <t0> <n>
  runs `<script> --time <t> --out <scratch.png>` for t = t0 + i / fps (i < n) in this one Python process,
  writes <out_dir>/f<i:05d>.svg (+ img_<hash>.png)"""
import hashlib, os, runpy, sys, tempfile

script, out_dir, fps, t0, n = sys.argv[1], sys.argv[2], float(sys.argv[3]), float(sys.argv[4]), int(sys.argv[5])
os.makedirs(out_dir, exist_ok=True)
root = os.path.dirname(os.path.abspath(script))
sys.path.insert(0, root)
os.chdir(root)

from PIL import Image, ImageColor, ImageDraw  # noqa: E402

VEC = ("RGB", "RGBA", "L", "LA")


# ---------------------------------------------------------------- what an image holds
def vl(im):
    return getattr(im, "_vl", None)


def set_vl(im, ops):
    try:
        im._vl = ops
    except Exception:
        pass
    return im


def raster_op(im):
    """an image as pixels: a PNG (deduplicated by content) placed at 0,0"""
    rgba = im.convert("RGBA") if im.mode != "RGBA" else im
    h = hashlib.sha1(rgba.tobytes()).hexdigest()[:16] + "_%dx%d" % rgba.size
    f = os.path.join(out_dir, "img_%s.png" % h)
    if not os.path.exists(f):
        rgba.save(f)
    return ("img", os.path.basename(f), rgba.size)


def content(im):
    ops = vl(im)
    return ops if ops is not None else [raster_op(im)]


def colour(c, mode):
    """Pillow fill -> (r, g, b, a) 0-255; for L images a grey level is coverage (a = level)"""
    if c is None:
        return None
    if isinstance(c, str):
        c = ImageColor.getcolor(c, "RGBA")
    if isinstance(c, (int, float)):
        if mode in ("L", "LA"):
            return (255, 255, 255, int(c))
        return (int(c), int(c), int(c), 255)
    c = tuple(int(x) for x in c)
    if mode in ("L", "LA"):
        return (255, 255, 255, c[0] if len(c) < 2 or mode == "L" else c[1])
    return c if len(c) == 4 else c[:3] + (255,)


def base(im):
    """what is on the image before a drawing step: its list, or (pixels so far) its picture as one image"""
    ops = vl(im)
    if ops is None and im.mode in VEC:
        ops = [raster_op(im)]
    return ops


def collapse(im):
    """no vector form for what just happened: the image is its pixels from here on"""
    set_vl(im, None)


# ---------------------------------------------------------------- Image hooks
_new = Image.new


def new(mode, size, color=0):
    im = _new(mode, size, color)
    if mode in VEC:
        c = colour(color, mode)
        set_vl(im, [("rect", (0, 0, size[0] - 1, size[1] - 1), c, None, 0)] if c and c[3] > 0 else [])
        im._solid = c
    return im


Image.new = new

_copy = Image.Image.copy


def copy(self):
    r = _copy(self)
    if vl(self) is not None:
        set_vl(r, list(vl(self)))
        r._solid = getattr(self, "_solid", None)
    for k in ("_chan_of", "_scale"):
        if hasattr(self, k):
            setattr(r, k, getattr(self, k))
    return r


Image.Image.copy = copy

_convert = Image.Image.convert


def convert(self, mode=None, *a, **k):
    r = _convert(self, mode, *a, **k)
    if vl(self) is not None and (mode in ("RGB", "RGBA") and self.mode in ("RGB", "RGBA") or mode == self.mode):
        set_vl(r, list(vl(self)))
        r._solid = getattr(self, "_solid", None)
    return r


Image.Image.convert = convert

_crop = Image.Image.crop


def crop(self, box=None):
    r = _crop(self, box)
    if box is not None and self.mode in VEC:
        # a crop of pixels is the same picture shifted and clipped (one PNG however the crop moves)
        l, t = box[0], box[1]
        set_vl(r, [("g", content(self), -l, -t, 1, 1, 1, (l, t, l + r.size[0], t + r.size[1]), None)])
    return r


Image.Image.crop = crop

_resize = Image.Image.resize


def resize(self, size, *a, **k):
    r = _resize(self, size, *a, **k)
    if vl(self) is not None:
        set_vl(r, [("g", vl(self), 0, 0, size[0] / self.size[0], size[1] / self.size[1], 1, None, None)])
    return r


Image.Image.resize = resize

_getchannel = Image.Image.getchannel


def getchannel(self, ch):
    r = _getchannel(self, ch)
    if ch in ("A", 3) and vl(self) is not None:
        r._chan_of, r._scale = id(self), 1.0
    return r


Image.Image.getchannel = getchannel

_point = Image.Image.point


def point(self, lut, mode=None):
    r = _point(self, lut, mode)
    if callable(lut) and self.mode == "L":
        try:
            s = lut(255) / 255.0
            linear = abs(lut(128) - 128 * s) <= 1.5 and abs(lut(0)) <= 0.5
        except Exception:
            linear = False
        if linear:
            if hasattr(self, "_chan_of"):
                r._chan_of, r._scale = self._chan_of, self._scale * s
            elif vl(self) is not None:
                set_vl(r, [("g", vl(self), 0, 0, 1, 1, s, None, None)])
    return r


Image.Image.point = point

_putalpha = Image.Image.putalpha


def putalpha(self, alpha):
    ops = vl(self)
    _putalpha(self, alpha)
    if ops is not None and getattr(alpha, "_chan_of", None) == id(self):
        set_vl(self, [("g", ops, 0, 0, 1, 1, alpha._scale, None, None)])
    else:
        collapse(self)


Image.Image.putalpha = putalpha

for name in ("putpixel", "putdata", "paste_raw"):
    if hasattr(Image.Image, name):
        orig = getattr(Image.Image, name)

        def wrap(self, *a, __o=orig, **k):
            r = __o(self, *a, **k)
            collapse(self)
            return r

        setattr(Image.Image, name, wrap)

_filter = Image.Image.filter


def filter_(self, f):
    return _filter(self, f)  # the result has no list: pixels


Image.Image.filter = filter_

_ac_method = Image.Image.alpha_composite


def alpha_composite_m(self, im, dest=(0, 0), source=(0, 0)):
    ops = base(self)
    _ac_method(self, im, dest, source)
    if ops is None:
        return
    if tuple(source) != (0, 0):
        collapse(self)
        return
    set_vl(self, ops + [("g", content(im), dest[0], dest[1], 1, 1, 1, None, None)])


Image.Image.alpha_composite = alpha_composite_m

_ac = Image.alpha_composite


def alpha_composite(a, b):
    r = _ac(a, b)
    set_vl(r, content(a) + [("g", content(b), 0, 0, 1, 1, 1, None, None)])
    return r


Image.alpha_composite = alpha_composite

_paste = Image.Image.paste


def paste(self, im, box=None, mask=None):
    ops = base(self)
    _paste(self, im, box, mask)
    if ops is None:
        return
    x, y = (0, 0) if box is None else (box[0], box[1])
    if isinstance(im, Image.Image):
        if mask is None:
            set_vl(self, ops + [("g", content(im), x, y, 1, 1, 1, None, None)])
            return
        solid = getattr(im, "_solid", None)
        if solid is not None and vl(im) is not None and len(vl(im)) <= 1 and vl(mask) is not None:
            # a solid colour painted through a drawn mask: the mask's shapes in that colour
            set_vl(self, ops + [("g", vl(mask), x, y, 1, 1, solid[3] / 255.0, None, solid)])
            return
        if solid is not None and vl(im) is not None and len(vl(im)) <= 1:
            # through a mask that is pixels (a blurred glow): the colour times the mask, as pixels
            layer = _new("RGBA", mask.size, solid[:3] + (0,))
            layer.putalpha(_point(mask.convert("L"), lambda v: int(v * solid[3] / 255)))
            set_vl(self, ops + [("g", [raster_op(layer)], x, y, 1, 1, 1, None, None)])
            return
        collapse(self)
        return
    c = colour(im, self.mode)
    if box is None:
        box = (0, 0, self.size[0], self.size[1])
    if mask is None and c is not None and len(box) == 4:
        set_vl(self, ops + [("rect", (box[0], box[1], box[2] - 1, box[3] - 1), c, None, 0)])
    else:
        collapse(self)


Image.Image.paste = paste

_composite = Image.composite


def composite(a, b, mask):
    return _composite(a, b, mask)  # pixels


Image.composite = composite


# ---------------------------------------------------------------- ImageDraw hooks
def drawn(name, rec):
    orig = getattr(ImageDraw.ImageDraw, name)

    def wrap(self, *a, **k):
        im = getattr(self, "_image", None)
        ops = base(im) if im is not None else None
        r = orig(self, *a, **k)
        if ops is not None:
            set_vl(im, ops)
        if ops is not None:
            try:
                op = rec(self, im, *a, **k)
            except Exception:
                op = None
            if op is None:
                collapse(im)
            else:
                ops.append(op)
        return r

    setattr(ImageDraw.ImageDraw, name, wrap)


def _box(xy):
    if len(xy) == 2 and not isinstance(xy[0], (int, float)):
        (x0, y0), (x1, y1) = xy
    else:
        x0, y0, x1, y1 = xy
    return (min(x0, x1), min(y0, y1), max(x0, x1), max(y0, y1))


def _pts(xy):
    if xy and isinstance(xy[0], (int, float)):
        return [(xy[i], xy[i + 1]) for i in range(0, len(xy) - 1, 2)]
    return [tuple(p) for p in xy]


drawn("rectangle", lambda d, im, xy, fill=None, outline=None, width=1: ("rect", _box(xy), colour(fill, im.mode), colour(outline, im.mode), width))
drawn("rounded_rectangle", lambda d, im, xy, radius=0, fill=None, outline=None, width=1, **k: ("rect", _box(xy), colour(fill, im.mode), colour(outline, im.mode), width, radius))
drawn("ellipse", lambda d, im, xy, fill=None, outline=None, width=1: ("ellipse", _box(xy), colour(fill, im.mode), colour(outline, im.mode), width))
drawn("line", lambda d, im, xy, fill=None, width=0, joint=None: ("line", _pts(xy), colour(fill, im.mode), max(1, width)))
drawn("polygon", lambda d, im, xy, fill=None, outline=None, width=1: ("poly", _pts(xy), colour(fill, im.mode), colour(outline, im.mode), width))


def _text(d, im, xy, text, fill=None, font=None, anchor=None, spacing=4, align="left", direction=None, features=None, language=None, stroke_width=0, stroke_fill=None, embedded_color=False, *a, **k):
    if "\n" in str(text) or stroke_width or font is None or not hasattr(font, "getmetrics"):
        return None
    if fill is None:
        fill = d.ink if False else (255 if im.mode in ("L", "LA") else (0, 0, 0))
    a = anchor or "la"
    if a[0] not in "lmr" or a[1] not in "as":
        return None
    asc, _ = font.getmetrics()
    x, y = xy
    base = y + asc if a[1] == "a" else y
    fam, style = font.getname()
    return ("text", (x, base), str(text), fam, style or "", font.size, colour(fill, im.mode), {"l": "start", "m": "middle", "r": "end"}[a[0]])


drawn("text", _text)


# ---------------------------------------------------------------- SVG
WEIGHTS = [("thin", 100), ("hairline", 100), ("ultralight", 200), ("extralight", 200), ("light", 300), ("book", 400),
           ("regular", 400), ("roman", 400), ("medium", 500), ("semibold", 600), ("demibold", 600), ("demi", 600),
           ("extrabold", 800), ("ultrabold", 800), ("heavy", 800), ("black", 900), ("bold", 700)]


def weight_of(style):
    s = style.lower().replace(" ", "").replace("-", "")
    for k, w in WEIGHTS:
        if k in s:
            return w
    return 400


def esc(s):
    return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def paint(c, opacity, over, attr):
    if over is not None:
        c = over[:3] + (c[3] if c else 255,)  # a mask's coverage, in the paint colour
    if c is None:
        return ""
    a = c[3] / 255.0 * opacity
    if a <= 0.001:
        return None
    return ' %s="#%02x%02x%02x"%s' % (attr, c[0], c[1], c[2], ' %s-opacity="%.4g"' % (attr, a) if a < 0.999 else "")


clip_no = [0]


def bounds(ops):
    """the box (in the ops' own space) of what is known to be drawn, or None when unknown (text)"""
    box = None
    for op in ops:
        k = op[0]
        if k == "img":
            b = (0, 0, op[2][0], op[2][1])
        elif k in ("rect", "ellipse"):
            b = (op[1][0], op[1][1], op[1][2] + 1, op[1][3] + 1)
        elif k in ("line", "poly"):
            xs, ys = [p[0] for p in op[1]], [p[1] for p in op[1]]
            w = op[3] if k == "line" else op[4]
            b = (min(xs) - w, min(ys) - w, max(xs) + w, max(ys) + w)
        elif k == "g":
            sb = bounds(op[1])
            if sb is None:
                return None
            _, _, dx, dy, sx, sy, _, clip, _ = op
            if clip:
                sb = (max(sb[0], clip[0]), max(sb[1], clip[1]), min(sb[2], clip[2]), min(sb[3], clip[3]))
            b = (dx + sx * sb[0], dy + sy * sb[1], dx + sx * sb[2], dy + sy * sb[3])
        else:
            return None
        box = b if box is None else (min(box[0], b[0]), min(box[1], b[1]), max(box[2], b[2]), max(box[3], b[3]))
    return box or (0, 0, 0, 0)


def emit(ops, out, opacity=1.0, over=None, xf=(0, 0, 1, 1), frame=None):
    """Everything is written in frame coordinates (xf = where this level sits: x, y, sx, sy; Pillow only shifts and
    scales), so the SVG has no nested transforms and every clip is a plain frame rectangle around its group."""
    X = lambda x: xf[0] + xf[2] * x  # noqa: E731
    Y = lambda y: xf[1] + xf[3] * y  # noqa: E731
    S = (abs(xf[2]) + abs(xf[3])) / 2
    for op in ops:
        k = op[0]
        if k == "g":
            _, sub, dx, dy, sx, sy, o, clip, col = op
            if o * opacity <= 0.001:
                continue
            inner = (X(dx), Y(dy), xf[2] * sx, xf[3] * sy)
            ab = None
            if clip:
                ab = (inner[0] + inner[2] * clip[0], inner[1] + inner[3] * clip[1], inner[0] + inner[2] * clip[2], inner[1] + inner[3] * clip[3])
                b = bounds(sub)
                if b is not None and frame:
                    # left out when it cuts nothing that shows (only what is off the frame anyway)
                    vis = (max(inner[0] + inner[2] * b[0], 0), max(inner[1] + inner[3] * b[1], 0), min(inner[0] + inner[2] * b[2], frame[0]), min(inner[1] + inner[3] * b[3], frame[1]))
                    if ab[0] <= vis[0] + 0.5 and ab[1] <= vis[1] + 0.5 and ab[2] >= vis[2] - 0.5 and ab[3] >= vis[3] - 0.5:
                        ab = None
            if ab:
                clip_no[0] += 1
                out.append('<clipPath id="c%d"><rect x="%g" y="%g" width="%g" height="%g"/></clipPath><g clip-path="url(#c%d)">' % (clip_no[0], ab[0], ab[1], ab[2] - ab[0], ab[3] - ab[1], clip_no[0]))
            emit(sub, out, opacity * o, col if col is not None else over, inner, frame)
            if ab:
                out.append("</g>")
        elif k == "img":
            _, f, (w, h) = op
            if over is not None:
                continue  # pixels inside a recoloured mask: not drawn as such
            out.append('<image href="%s" x="%g" y="%g" width="%g" height="%g"%s/>' % (f, X(0), Y(0), w * xf[2], h * xf[3], ' opacity="%.4g"' % opacity if opacity < 0.999 else ""))
        elif k in ("rect", "ellipse"):
            (x0, y0, x1, y1), fill, line, width = op[1], op[2], op[3], op[4]
            f = paint(fill, opacity, over, "fill")
            sp = paint(line, opacity, over, "stroke") if line else ""
            if f is None and not sp:
                continue
            f = f or ' fill="none"'
            sw = ' stroke-width="%g"' % (width * S) if sp else ""
            ins = width / 2 if sp else 0
            if k == "rect":
                r = op[5] if len(op) > 5 else 0
                out.append('<rect x="%g" y="%g" width="%g" height="%g"%s%s%s%s/>' % (X(x0 + ins), Y(y0 + ins), (x1 - x0 + 1 - 2 * ins) * xf[2], (y1 - y0 + 1 - 2 * ins) * xf[3], ' rx="%g"' % (r * S) if r else "", f, sp or "", sw))
            else:
                out.append('<ellipse cx="%g" cy="%g" rx="%g" ry="%g"%s%s%s/>' % (X((x0 + x1 + 1) / 2), Y((y0 + y1 + 1) / 2), (x1 - x0 + 1) / 2 * xf[2], (y1 - y0 + 1) / 2 * xf[3], f, sp or "", sw))
        elif k == "line":
            _, pts, c, width = op
            sp = paint(c, opacity, over, "stroke")
            if not sp or len(pts) < 2:
                continue
            out.append('<polyline points="%s" fill="none"%s stroke-width="%g"/>' % (" ".join("%g,%g" % (X(p[0]), Y(p[1])) for p in pts), sp, width * S))
        elif k == "poly":
            _, pts, fill, line, width = op
            f = paint(fill, opacity, over, "fill")
            sp = paint(line, opacity, over, "stroke") if line else ""
            if f is None and not sp:
                continue
            out.append('<polygon points="%s"%s%s%s/>' % (" ".join("%g,%g" % (X(p[0]), Y(p[1])) for p in pts), f or ' fill="none"', sp or "", ' stroke-width="%g"' % (width * S) if sp else ""))
        elif k == "text":
            _, (x, y), text, fam, style, size, c, anchor = op
            f = paint(c, opacity, over, "fill")
            if not f or not text.strip():
                continue
            out.append('<text x="%g" y="%g" font-family="%s" font-weight="%d"%s font-size="%g"%s%s xml:space="preserve">%s</text>' % (
                X(x), Y(y), esc(fam), weight_of(style), ' font-style="italic"' if "italic" in style.lower() or "oblique" in style.lower() else "", size * S,
                ' text-anchor="%s"' % anchor if anchor != "start" else "", f, esc(text)))


def svg_of(im):
    out = ['<svg xmlns="http://www.w3.org/2000/svg" width="%d" height="%d" viewBox="0 0 %d %d">' % (im.size + im.size)]
    clip_no[0] = 0
    emit(content(im), out, frame=im.size)
    out.append("</svg>")
    return "".join(out)


# ---------------------------------------------------------------- run
scratch = tempfile.mkdtemp(prefix="pillow-svg-")
state = {"file": None, "done": False}
_save = Image.Image.save


def save(self, fp, *a, **k):
    if state["file"] and not state["done"] and isinstance(fp, str) and os.path.abspath(fp).startswith(scratch):
        with open(state["file"], "w") as f:
            f.write(svg_of(self))
        state["done"] = True
        return None
    return _save(self, fp, *a, **k)


Image.Image.save = save
for i in range(n):
    t = round(t0 + i / fps, 6)
    state.update(file=os.path.join(out_dir, "f%05d.svg" % i), done=False)
    sys.argv = [script, "--time", repr(t), "--out", os.path.join(scratch, "frame.png")]
    try:
        runpy.run_path(script, run_name="__main__")
    except SystemExit as e:
        if e.code not in (None, 0):
            raise
    if not state["done"]:
        raise SystemExit("%s wrote no frame for --time %s" % (script, t))
print(n)
