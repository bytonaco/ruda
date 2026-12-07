import tempfile
import unittest
from pathlib import Path

import release

ROOT = Path(__file__).resolve().parent.parent


class Tag(unittest.TestCase):
    def test_parses_stable_tag(self):
        self.assertEqual(release.parse_tag("v1.2.3"), "1.2.3")

    def test_rejects_malformed_tags(self):
        for bad in ["1.2.3", "v1.2", "v1.2.3-rc1", "vx.y.z", "v01.2.3", ""]:
            with self.assertRaises(ValueError, msg=bad):
                release.parse_tag(bad)

    def test_workspace_version_read_from_cargo_toml(self):
        text = '[workspace.package]\nversion = "0.4.2"\nedition = "2024"\n'
        self.assertEqual(release.workspace_version(text), "0.4.2")

    def test_tag_must_match_workspace_version(self):
        text = '[workspace.package]\nversion = "0.4.2"\n'
        self.assertEqual(release.check_tag("v0.4.2", text), "0.4.2")
        with self.assertRaises(ValueError):
            release.check_tag("v0.4.3", text)


class Plist(unittest.TestCase):
    def test_render_stamps_version_and_registers_scheme(self):
        template = (ROOT / "packaging/macos/Info.plist.in").read_text()
        out = release.render_plist(template, "1.2.3")
        self.assertIn("<string>1.2.3</string>", out)
        self.assertNotIn("@VERSION@", out)
        self.assertIn("<string>ruda</string>", out)
        self.assertIn("CFBundleURLSchemes", out)

    def test_render_rejects_template_without_placeholder(self):
        with self.assertRaises(ValueError):
            release.render_plist("<plist/>", "1.0.0")


class Packaging(unittest.TestCase):
    def test_repo_packaging_is_valid(self):
        self.assertEqual(release.validate_packaging(ROOT), [])

    def test_missing_locale_is_reported(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root / "packaging/macos/en.lproj").mkdir(parents=True)
            problems = release.validate_packaging(root)
            self.assertTrue(any("es" in p for p in problems))
            self.assertTrue(any("pt-BR" in p for p in problems))


if __name__ == "__main__":
    unittest.main()
