"""One frame of scene.py: python render_frame.py --time 0.5 --out f.png"""
import argparse

from manim import tempconfig

import scene

if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--time", type=float, required=True)
    ap.add_argument("--out", required=True)
    a = ap.parse_args()
    with tempconfig({"pixel_width": 320, "pixel_height": 180, "write_to_movie": False, "disable_caching": True, "verbosity": "WARNING"}):
        s = scene.Box()
        s.frame_time = a.time
        s.render()
        s.camera.get_image().save(a.out)
