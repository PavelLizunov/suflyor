import hashlib
import json
import unittest

from rc_manifest import verify


class ManifestTest(unittest.TestCase):
    def setUp(self):
        self.tag = "v1.0.0-rc.1"
        self.data = dict(version=self.tag[1:], commit="a" * 40, tree="b" * 40, assets=[
            dict(name="suflyor-slint-setup.exe", sha256="1" * 64),
            dict(name="Suflyor-1.0.0-rc.1-macos-arm64.dmg", sha256="2" * 64),
            dict(name="suflyor-1.0.0-rc.1-omarchy-linux-x86_64.tar.zst", sha256="3" * 64),
        ])

    def check(self, digest=None):
        raw = json.dumps(self.data).encode()
        return verify(raw, digest or hashlib.sha256(raw).hexdigest(), self.tag, "a" * 40, "b" * 40)

    def test_matches_all_packages(self):
        self.assertEqual(self.check(), {"windows": "1" * 64, "macos": "2" * 64, "omarchy": "3" * 64})

    def test_identity(self):
        with self.assertRaises(ValueError):
            self.check("f" * 64)
        for key in ("commit", "tree", "version"):
            with self.subTest(key=key):
                original = self.data[key]
                self.data[key] = "other"
                with self.assertRaises(ValueError):
                    self.check()
                self.data[key] = original

    def test_incomplete_or_duplicate_assets(self):
        self.data["assets"].pop()
        with self.assertRaises(ValueError):
            self.check()
        self.data["assets"].append(self.data["assets"][0])
        with self.assertRaises(ValueError):
            self.check()


if __name__ == "__main__":
    unittest.main()
