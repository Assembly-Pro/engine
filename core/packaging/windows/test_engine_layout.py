"""Tests for engine_layout.py (any OS: python3 -m unittest packaging/windows/test_engine_layout.py)."""
import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import engine_layout  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
APP_WXS = Path(__file__).resolve().parent / 'filmcraft.wxs'


def touch(path, text='x'):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


class Stage(unittest.TestCase):
    def stage(self, with_helper):
        d = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, d)
        touch(d / 'bin/assembly.exe')
        # The motion engine and the root NOTICE (license_docs.py): fakes, so the test runs from any checkout.
        for f in ('NOTICE', 'ATTRIBUTION.md', 'LICENSE-MIT-upstream', 'LICENSE-APACHE-upstream'):
            touch(d / 'motion' / f, 'motion ' + f)
        touch(d / 'NOTICE', 'root NOTICE')
        env = {'ASSEMBLY_MOTION_SRC': str(d / 'motion'), 'ASSEMBLY_NOTICE': str(d / 'NOTICE')}
        old = {k: os.environ.get(k) for k in env}
        os.environ.update(env)
        self.addCleanup(lambda: [os.environ.pop(k, None) if v is None else os.environ.__setitem__(k, v) for k, v in old.items()])
        if with_helper:
            touch(d / 'bin/appa-scene-helper.exe')
        engine_layout.stage(ROOT, d / 'bin', d / 'stage')
        return d / 'stage'

    def test_engine_only_no_desktop_app(self):
        s = self.stage(with_helper=False)
        files = engine_layout.staged(s)
        self.assertIn('assembly.exe', files)
        self.assertIn('capture/replay.mjs', files)
        self.assertIn('capture/package.json', files)
        self.assertIn('claude-code-plugin/.claude-plugin/plugin.json', files)
        self.assertIn('claude-code-plugin/skills/assembly-engine/SKILL.md', files)
        self.assertIn('docs/README-WINDOWS.md', files)
        self.assertIn('docs/PC-TEST-CHECKLIST.md', files)
        self.assertIn('docs/licenses/LICENSE', files)
        self.assertIn('docs/licenses/LICENSE-PLUGIN-EXCEPTION', files)
        self.assertIn('docs/licenses/NOTICE', files)
        self.assertIn('docs/licenses/core/LICENSE-MIT-upstream', files)
        self.assertIn('docs/licenses/motion/LICENSE-MIT-upstream', files)
        self.assertIn('docs/licenses/motion/NOTICE', files)
        self.assertEqual((s / 'docs/licenses/NOTICE').read_text(), 'root NOTICE')
        mit = (s / 'docs/licenses/LICENSE-MIT-upstream').read_text()
        self.assertTrue(mit.startswith((ROOT / 'LICENSE-MIT-upstream').read_text()) and mit.endswith('motion LICENSE-MIT-upstream'), 'both MIT texts')
        self.assertTrue((s / 'install.ps1').is_file())
        self.assertFalse(any(f.startswith('vendor/') or 'helper' in f for f in files))
        self.assertFalse(any(f.endswith('.exe') and f != 'assembly.exe' for f in files))
        self.assertFalse(any('node_modules' in f or f.startswith('capture/test') for f in files))

    def test_helper_brings_its_libraries_and_licence(self):
        files = engine_layout.staged(self.stage(with_helper=True))
        self.assertIn('appa-scene-helper.exe', files)
        self.assertTrue(any(f.startswith('vendor/three/') for f in files))
        self.assertIn('docs/licenses/3d-helper/LICENSE-deno.md', files)
        self.assertFalse(any(f.startswith('vendor/assets/') for f in files))


class Wxs(unittest.TestCase):
    def test_every_staged_file_is_in_the_wxs_and_nothing_else(self):
        with tempfile.TemporaryDirectory() as d:
            stage = Path(d) / 'stage'
            for rel in ('assembly.exe', 'appa-scene-helper.exe', 'vendor/three/build/three.module.js',
                        'vendor/appa/a & b.js', 'capture/replay.mjs', 'docs/licenses/NOTICE', 'install.ps1'):
                touch(stage / rel)
            touch(Path(d) / 'icon.ico')
            out = Path(d) / 'engine.wxs'
            out.write_text(engine_layout.wxs(stage, '0.2.1', Path(d) / 'icon.ico'))
            self.assertEqual(engine_layout.listed(out), engine_layout.staged(stage))
            self.assertIn('install.ps1', engine_layout.listed(out))  # -SetupReplay after an MSI install
            text = out.read_text()
            self.assertIn('<File Id="CliExe" Name="assembly.exe"', text)
            self.assertIn('beta, untested', text)
            self.assertIn('Name="PATH"', text)
            self.assertIn(engine_layout.UPGRADE_CODE, text)
            self.assertIn('[INSTALLFOLDER]install.ps1&quot; -SetupReplay', text)
            self.assertIn('<ComponentRef Id="SetupReplayShortcut"/>', text)

    def test_not_the_desktop_apps_upgrade_code(self):
        if APP_WXS.exists():  # the desktop app installer is not in the public repo
            self.assertNotIn(engine_layout.UPGRADE_CODE, APP_WXS.read_text())


if __name__ == '__main__':
    unittest.main()
