# python3 -m unittest discover -s tools/capture/test -p 'test_*.py'   (the matplotlib case runs when matplotlib
# is installed, and also captures + replays when Node and the capture packages are there)
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
TOOLS = os.path.dirname(HERE)
sys.path.insert(0, TOOLS)
import svgframes  # noqa: E402


class Fit(unittest.TestCase):
    def test_root_is_sized_and_keeps_its_view_box(self):
        out = svgframes.fit('<?xml version="1.0"?>\n<svg width="460.8pt" height="259.2pt" viewBox="0 0 460.8 259.2"><g/></svg>', 1920, 1080)
        self.assertEqual(out, '<svg width="1920" height="1080" viewBox="0 0 460.8 259.2"><g/></svg>')

    def test_a_missing_view_box_comes_from_the_old_size(self):
        out = svgframes.fit("<svg width='100px' height='50px'><g/></svg>", 200, 100)
        self.assertEqual(out, '<svg width="200" height="100" viewBox="0 0 100 50"><g/></svg>')

    def test_not_an_svg(self):
        with self.assertRaises(ValueError):
            svgframes.fit("<html></html>", 10, 10)

    def test_natural_order(self):
        self.assertEqual(sorted(["f10.svg", "f2.svg", "f1.svg"], key=svgframes.natural_key), ["f1.svg", "f2.svg", "f10.svg"])

    def test_empty_folder_and_bad_args_fail_cleanly(self):
        with tempfile.TemporaryDirectory() as d:
            self.assertEqual(svgframes.main([d, "--out", os.path.join(d, "o")]), 1)
            with self.assertRaises(SystemExit):
                svgframes.main([d, "--size", "0x0"])


class Matplotlib(unittest.TestCase):
    def test_matplotlib_frames_come_in_as_editable_svg_layers(self):
        try:
            import matplotlib
        except ImportError:
            self.skipTest("matplotlib not installed")
        matplotlib.use("Agg")
        import matplotlib.pyplot as plt

        plt.rcParams["svg.fonttype"] = "none"  # text stays text (editable), not glyph paths
        plt.rcParams["svg.hashsalt"] = "appa"  # the same ids in every frame
        d = tempfile.mkdtemp(prefix="appa-svgframes-")
        try:
            frames = os.path.join(d, "frames")
            os.makedirs(frames)
            fig, ax = plt.subplots(figsize=(6.4, 3.6))
            for i in range(10):
                ax.clear()
                ax.set_ylim(0, 7)
                ax.set_title("Sales")
                ax.bar(["A", "B", "C"], [v * (i + 1) / 10 for v in (3, 5, 6)])
                fig.savefig(os.path.join(frames, "frame_%d.svg" % i))
            plt.close(fig)
            inp = os.path.join(d, "input")
            self.assertEqual(svgframes.convert(frames, inp, 10, (640, 360)), 10)
            self.assertTrue(os.path.isfile(os.path.join(inp, "frames.cjs")))
            node = shutil.which("node")
            if not node or not os.path.isdir(os.path.join(TOOLS, "node_modules", "playwright")):
                return
            cap = os.path.join(d, "cap")
            run = lambda *a: subprocess.run([node, *a], check=True, capture_output=True)
            run(os.path.join(TOOLS, "capture.mjs"), inp, cap, "--seconds", "1", "--fps", "10", "--size", "640x360", "--name", "Sales")
            with open(os.path.join(cap, "capture.json")) as f:
                c = json.load(f)
            self.assertEqual((c["route"], len(c["frames"])), ("svg-frames", 10))
            self.assertTrue(any(i.get("tag") == "text" and i.get("text") == "Sales" for i in c["frames"][0]["items"]), "the title is text")
            run(os.path.join(TOOLS, "replay.mjs"), cap)
            with open(os.path.join(cap, "spec.json")) as f:
                layers = json.load(f)["comps"]["Sales"]["layers"]
            self.assertTrue(any('"keys"' in json.dumps(l) for l in layers), "the bars grow as keyframes")
        finally:
            shutil.rmtree(d, ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
