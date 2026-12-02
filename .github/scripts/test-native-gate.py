"""Exercise the native gate on disposable Windows Git indexes, without Cargo."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path


GATE = Path(__file__).resolve().parents[2] / "scripts" / "git-gate-native.ps1"
KNOWLEDGE = Path("overlay-backend/knowledge")


class NativeGateTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.git("init", "-q")
        self.git("config", "core.hooksPath", "unused-hooks")
        (self.root / "scripts").mkdir()
        shutil.copyfile(GATE, self.root / "scripts" / GATE.name)
        self.stage(KNOWLEDGE / "glossary.md")
        self.git("add", "scripts")
        self.git("-c", "user.name=Gate", "-c", "user.email=gate@example.invalid",
                 "-c", "commit.gpgsign=false", "commit", "-qm", "fixture")

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, check=True, capture_output=True)

    def stage(self, relative):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a", encoding="utf-8") as target:
            target.write("change\n")
        self.git("add", "--", relative)

    def gate(self, *args):
        result = subprocess.run(
            ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
             "scripts/git-gate-native.ps1", "commit", *args], cwd=self.root,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace",
            timeout=30,
        )
        self.assertEqual(result.returncode, 0, result.stdout)
        return result.stdout

    def test_docs_commit_skips_cargo(self):
        self.stage(KNOWLEDGE / "AGENTS.md")
        output = self.gate()
        self.assertIn("OK (docs-only; no Cargo work)", output)
        self.assertNotIn("fmt --check", output)

    def test_embedded_inputs(self):
        for name in ("glossary.md", "commands.md", "patterns.md"):
            with self.subTest(name=name):
                self.git("reset", "-q", "--hard", "HEAD")
                self.stage(KNOWLEDGE / name)
                self.assertIn("tier=targeted files=1 crates=overlay-backend", self.gate("-ListOnly"))

    def test_rename_remembers_compiled_source(self):
        self.git("mv", str(KNOWLEDGE / "glossary.md"), "README.md")
        self.assertIn("tier=targeted files=2 crates=overlay-backend", self.gate("-ListOnly"))

    def test_mixed_diff(self):
        self.stage("README.md")
        self.stage("overlay-backend/src/lib.rs")
        self.assertIn("tier=targeted files=2 crates=overlay-backend", self.gate("-ListOnly"))


if __name__ == "__main__":
    unittest.main()
