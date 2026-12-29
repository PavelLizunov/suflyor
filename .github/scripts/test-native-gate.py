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
        for key in ("GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_CONFIG",
                    "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"):
            if key in os.environ:
                self.fail(f"Unset {key} before creating a disposable checkout")
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.git("init", "-q")
        self.git("config", "--file", str(self.root / ".git/config"), "core.hooksPath", "unused-hooks")
        (self.root / "scripts").mkdir()
        shutil.copyfile(GATE, self.root / "scripts" / GATE.name)
        self.stage(KNOWLEDGE / "glossary.md")
        self.git("add", "scripts")
        self.commit_fixture()

    def commit_fixture(self):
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

    def powershell(self, *args, env=None, expected=0):
        # The CI parent runs pwsh, but the gate uses Windows PowerShell 5.1.
        # Resolve Get-FileHash from its own Utility module, not the parent's.
        env = (os.environ if env is None else env).copy()
        env["PSMODULEPATH"] = str(Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/Modules")
        result = subprocess.run(
            ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", *args],
            cwd=self.root, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, errors="replace", timeout=30,
        )
        self.assertEqual(result.returncode, expected, result.stdout)
        return result.stdout

    def gate(self, stage, *args, expected=0):
        return self.powershell("-File", f"scripts/{GATE.name}", stage, *args, expected=expected)

    def trace_checks(self, name, debug=None, fail_build=False, prepare=False, switch=False):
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
            'if ($env:SWITCH_HEAD) { git checkout -q -b temporary; git checkout -q - }\n'
            'exit 0\n', encoding="ascii")
        (scripts / "stage-directml.ps1").write_text(
            'Add-Content trace.log "stage"\nexit 0\n', encoding="ascii")
        trace = self.root / "trace.log"
        trace.unlink(missing_ok=True)
        env = os.environ.copy()
        for key in ("CARGO_PROFILE_DEV_DEBUG", "CARGO_PROFILE_TEST_DEBUG", "FAIL_BUILD", "SWITCH_HEAD"):
            env.pop(key, None)
        if debug:
            env.update(CARGO_PROFILE_DEV_DEBUG=debug[0], CARGO_PROFILE_TEST_DEBUG=debug[1])
        if fail_build:
            env["FAIL_BUILD"] = "1"
        if switch:
            env["SWITCH_HEAD"] = "1"
        args = ["manual", "-Base", "HEAD"] if name == GATE.name else []
        if prepare:
            for key in ("CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR", "CARGO_BUILD_TARGET"):
                env.pop(key, None)
            (self.root / ".gitignore").write_text("/trace.log\n", encoding="ascii")
            self.git("add", "--", "scripts", ".gitignore")
            self.commit_fixture()
            args = ["prepare", "-Base", self.rev("HEAD^"), "-PushTip", self.rev("HEAD")]
        failed = fail_build or switch
        output = self.powershell("-File", str(scripts / name), *args, env=env, expected=1 if failed else 0)
        if prepare:
            self.assertNotIn(" OK (", output)
            self.assertNotIn("[gate:push]", output)
            if not failed:
                self.assertIn("No tests ran.", output)
        lines = trace.read_text().splitlines()
        profile = ",".join(debug or ("0", "0"))
        self.assertTrue(all(line == "stage" or line.startswith(profile + " ") for line in lines), lines)
        return [line.partition(" ")[2] if line != "stage" else line for line in lines]

    def rev(self, ref):
        return subprocess.check_output(["git", "rev-parse", ref], cwd=self.root, text=True).strip()

    def test_prepare_compiles_once_without_staging_or_approving(self):
        self.stage("slint-experiment/src/lib.rs")
        self.stage("suflyor-tts/src/main.rs")
        check, build = self.trace_checks(GATE.name, prepare=True)
        self.assertTrue(check.startswith("check --locked "))
        self.assertIn("--lib --bin overlay-host", build)
        self.assertTrue(build.endswith(" --no-run"))
        self.assertEqual(build.count("--test "), 18)
        # The final gate must run everything it selected from the full range.
        output = self.gate("push", "-Base", self.rev("HEAD^"))
        self.assertIn("[gate:push] OK (targeted)", output)
        trace = (self.root / "trace.log").read_text()
        self.assertEqual(trace.count("stage\n"), 2)
        self.assertIn(build.removesuffix(" --no-run") + "\n", trace)

    def test_prepare_rejects_wrong_tip_dirty_tree_and_full(self):
        base = self.rev("HEAD")
        self.stage("slint-experiment/ui/sample.slint")
        self.commit_fixture()
        tip = self.rev("HEAD")
        args = ["prepare", "-Base", base, "-PushTip"]
        for suffix in ([base], [tip, "-Full"]):
            self.gate(*args, *suffix, expected=1)
        self.stage("slint-experiment/src/lib.rs")
        self.gate(*args, tip, expected=1)

    def test_dependency_change_skips_preparation_only(self):
        self.stage("slint-experiment/Cargo.lock")
        self.commit_fixture()
        args = ["-Base", self.rev("HEAD^"), "-PushTip", self.rev("HEAD")]
        output = self.gate("prepare", *args)
        self.assertIn("Dependency inputs changed", output)
        self.assertIn("No tests ran.", output)
        self.assertNotIn("compile check", output)
        final = self.gate("push", *args, "-ListOnly")
        self.assertIn("tier=targeted", final)
        self.assertIn("crates=slint-experiment", final)
        self.assertNotIn("Skipping preparation", final)

    def test_prepare_error_is_not_a_pass(self):
        self.stage("slint-experiment/src/lib.rs")
        lines = self.trace_checks(GATE.name, fail_build=True, prepare=True)
        self.assertEqual(len(lines), 2)
        self.assertTrue(lines[-1].endswith("--no-run"))

    def test_prepare_stops_before_test_compilation_on_a_fast_branch_switch(self):
        self.stage("slint-experiment/src/lib.rs")
        commands = self.trace_checks(GATE.name, prepare=True, switch=True)
        self.assertEqual(len(commands), 1)
        self.assertTrue(commands[0].startswith("check --locked "))

    def test_runtime_staging_replaces_stale_copy_and_rejects_missing_source(self):
        crate = self.root / "slint-experiment"
        source = crate / "target/debug/DirectML.dll"
        staged = source.parent / "deps" / source.name
        staged.parent.mkdir(parents=True)
        staged.write_bytes(b"old")
        args = ("-File", str(GATE.with_name("stage-directml.ps1")), "-CrateDir", str(crate), "-Required")
        self.powershell(*args, expected=1)
        source.write_bytes(b"new")
        self.powershell(*args)
        self.assertEqual(staged.read_bytes(), source.read_bytes())

    def test_selected_tests_build_once_before_directml(self):
        for path, units in [("ui/example.slint", False), ("build.rs", True), ("src/lib.rs", True)]:
            with self.subTest(path=path):
                self.git("reset", "-q", "--hard", "HEAD")
                self.stage("slint-experiment/" + path)
                fmt, check, build, stage, run = self.trace_checks(GATE.name, ("1", "2") if units else None)
                self.assertTrue(fmt.startswith("fmt ") and check.startswith("check "))
                self.assertEqual(stage, "stage")
                self.assertEqual(build, run + " --no-run")
                self.assertTrue(run.startswith("test --locked "))
                self.assertEqual("--lib --bin overlay-host" in run, units)
                self.assertEqual(run.count("--test "), 18)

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
        output = self.gate("commit")
        self.assertIn("OK (docs-only; no Cargo work)", output)
        self.assertNotIn("fmt --check", output)

    def test_embedded_inputs(self):
        for name in ("glossary.md", "commands.md", "patterns.md"):
            with self.subTest(name=name):
                self.git("reset", "-q", "--hard", "HEAD")
                self.stage(KNOWLEDGE / name)
                self.assertIn("tier=targeted files=1 crates=overlay-backend", self.gate("commit", "-ListOnly"))

    def test_rename_remembers_compiled_source(self):
        self.git("mv", str(KNOWLEDGE / "glossary.md"), "README.md")
        self.assertIn("tier=targeted files=2 crates=overlay-backend", self.gate("commit", "-ListOnly"))

    def test_mixed_diff(self):
        self.stage("README.md")
        self.stage("overlay-backend/src/lib.rs")
        self.assertIn("tier=targeted files=2 crates=overlay-backend", self.gate("commit", "-ListOnly"))

    def test_manual_base_includes_staged_and_untracked_utf8_paths(self):
        self.stage("overlay-backend/src/словарь.rs")
        self.assertIn("crates=overlay-backend", self.gate("commit", "-ListOnly"))
        path = self.root / "slint-experiment/ui/окно.slint"
        path.parent.mkdir(parents=True)
        path.touch()
        for base in ("HEAD", "missing"):
            with self.subTest(base=base):
                result = self.gate("manual", "-ListOnly", "-Base", base)
                self.assertIn("tier=targeted files=2 crates=overlay-backend,slint-experiment", result)

    def test_explicit_full_includes_empty_diff(self):
        self.assertIn("tier=full files=0", self.gate("push", "-ListOnly", "-Base", "HEAD", "-Full"))
        self.assertIn("no changed files", self.gate("push", "-ListOnly", "-Base", "HEAD"))
        (self.root / "scripts/ci.ps1").write_text("Write-Output FULL_FIXTURE\nexit 0\n")
        output = self.gate("push", "-Base", "HEAD", "-Full")
        self.assertIn("FULL_FIXTURE", output)

    def test_missing_push_base_with_utf8_output(self):
        self.stage("slint-experiment/src/pending.rs")
        result = self.powershell(
            "-Command", "$OutputEncoding = [Text.Encoding]::UTF8; "
            "& ./scripts/git-gate-native.ps1 push -ListOnly -Base missing")
        self.assertIn("tier=targeted files=2 crates=overlay-backend", result)
        self.assertIn("overlay-backend/knowledge/glossary.md", result)
        self.assertNotIn("pending.rs", result)

    def test_push_from_remote_tip_includes_the_whole_range(self):
        for path in ["overlay-backend/src/lib.rs", "README.md"]:
            self.stage(path)
            self.commit_fixture()
        tip = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=self.root, text=True).strip()
        result = self.gate("push", "-ListOnly", "-Base", "HEAD~2", "-PushTip", tip)
        self.assertIn("files=2 crates=overlay-backend", result)
        result = self.gate("push", "-ListOnly", "-Base", "missing")
        self.assertIn("files=4 crates=overlay-backend", result)
        self.assertIn("overlay-backend/knowledge/glossary.md", result)
        rejected = self.gate("push", "-ListOnly", "-Base", "HEAD~2", "-PushTip", "0" * len(tip), expected=1)
        self.assertIn("Push tip is not checked out", rejected)


if __name__ == "__main__":
    unittest.main()
