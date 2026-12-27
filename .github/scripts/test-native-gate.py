"""Exercise the native gate on disposable Windows Git indexes, without Cargo."""

import os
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

    def trace_checks(self, name, debug=None, fail_build=False):
        # Exercise the actual selection and ordering without a compiler, DLL
        # download or dependency on the runner's user profile.
        scripts = self.root / "scripts"
        source = (GATE.parent / name).read_text(encoding="utf-8")
        cargo = next(line for line in source.splitlines() if line.endswith(("cargo.exe'", 'cargo.exe"')))
        variable = cargo.split(" = ")[0]
        self.assertIn(variable, ("$cargo", "$cargoExe"))
        (scripts / name).write_text(source.replace(cargo,
            f"{variable} = Join-Path $PSScriptRoot 'trace.ps1'"), encoding="utf-8")
        (scripts / "trace.ps1").write_text(
            'Add-Content trace.log "$env:CARGO_PROFILE_DEV_DEBUG,$env:CARGO_PROFILE_TEST_DEBUG $args"\n'
            'if ($env:FAIL_BUILD -and $args -contains "--no-run") { exit 7 }\n'
            'exit 0\n', encoding="ascii")
        (scripts / "stage-directml.ps1").write_text(
            'Add-Content trace.log "stage"\nexit 0\n', encoding="ascii")
        trace = self.root / "trace.log"
        trace.unlink(missing_ok=True)
        env = os.environ.copy()
        for key in ("CARGO_PROFILE_DEV_DEBUG", "CARGO_PROFILE_TEST_DEBUG", "FAIL_BUILD"):
            env.pop(key, None)
        if debug:
            env.update(CARGO_PROFILE_DEV_DEBUG=debug[0], CARGO_PROFILE_TEST_DEBUG=debug[1])
        if fail_build:
            env["FAIL_BUILD"] = "1"
        args = ["manual", "-Base", "HEAD"] if name == GATE.name else []
        run = subprocess.run(
            ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
             str(scripts / name), *args], cwd=self.root, env=env,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace", timeout=30)
        self.assertEqual(run.returncode, 1 if fail_build else 0, run.stdout)
        lines = trace.read_text().splitlines()
        profile = ",".join(debug or ("0", "0"))
        self.assertTrue(all(line == "stage" or line.startswith(profile + " ") for line in lines), lines)
        return [line.partition(" ")[2] if line != "stage" else line for line in lines]

    def test_selected_tests_build_once_before_directml(self):
        for path, units in [("ui/example.slint", False), ("src/lib.rs", True)]:
            with self.subTest(path=path):
                self.stage("slint-experiment/" + path)
                fmt, check, build, stage, run = self.trace_checks(GATE.name, ("1", "2") if units else None)
                self.assertTrue(fmt.startswith("fmt ") and check.startswith("check "))
                self.assertEqual(stage, "stage")
                self.assertEqual(build, run + " --no-run")
                self.assertTrue(run.startswith("test --locked "))
                self.assertEqual("--lib --bin overlay-host" in run, units)
                self.assertEqual(run.count("--test "), 19)

    def test_failed_build_stops_before_staging(self):
        self.stage("slint-experiment/src/lib.rs")
        lines = self.trace_checks(GATE.name, fail_build=True)
        self.assertTrue(lines[-1].endswith("--no-run"))
        self.assertNotIn("stage", lines)

    def test_stable_profile_and_coverage(self):
        for options in (None, ("2", "1")):
            with self.subTest(debug=options):
                commands = self.trace_checks("ci.ps1", options)
                self.assertEqual(sum(cmd.startswith("clippy ") for cmd in commands), 5)
                self.assertEqual(sum(cmd.startswith("test ") and "--no-run" not in cmd for cmd in commands), 5)
                self.assertEqual(commands.count("stage"), 2)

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
