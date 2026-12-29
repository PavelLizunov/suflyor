"""Linux-side tests of the immutable transport to a reserved Windows worker."""

from contextlib import chdir
import fcntl
import hashlib
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import MagicMock, patch

LAUNCHER = Path(__file__).resolve().parents[2] / "scripts/prepare-windows.py"
WORKER = LAUNCHER.with_name("prepare-windows-job.py")


class Transport(unittest.TestCase):
    def setUp(self):
        for key in ("GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_CONFIG",
                    "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"):
            if key in os.environ:
                self.fail(f"Unset {key} before creating a disposable checkout")
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.repo = Path(temp.name) / "checkpoint"
        self.repo.mkdir()
        self.helper = self.repo / "scripts" / LAUNCHER.name
        self.helper.parent.mkdir()
        shutil.copyfile(LAUNCHER, self.helper)
        shutil.copyfile(WORKER, self.helper.with_name(WORKER.name))
        self.git("init", "-q")
        self.git("config", "--file", str(self.repo / ".git/config"), "core.hooksPath", "unused")
        self.base = self.commit("slint-experiment/source.rs")
        self.tip = self.commit("slint-experiment/ui/index.slint")

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.repo, text=True).strip()

    def commit(self, filename):
        path = self.repo / filename
        path.parent.mkdir(parents=True, exist_ok=True)
        path.touch()
        self.git("add", ".")
        self.git("-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
                 "-c", "commit.gpgsign=false", "commit", "-qm", "fixture")
        return self.git("rev-parse", "HEAD")

    def command(self, base, sha, *extra):
        return subprocess.run([sys.executable, self.helper, "--base", base, "--sha", sha, *extra],
                              env={"HOME": str(self.repo.parent), "PATH": "/usr/bin:/bin"},
                              text=True, capture_output=True, timeout=10)

    def test_list_without_remote_and_wrong_tip(self):
        result = self.command(self.base, self.tip, "--list-only")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("slint-experiment/ui/index.slint", result.stdout)
        self.assertNotEqual(self.command(self.base, self.base).returncode, 0)

    def test_ambiguous_repository_environment_is_rejected(self):
        git = runpy.run_path(str(self.helper))["git"]
        for name in ("GIT_DIR", "GIT_CONFIG", "GIT_WORK_TREE", "GIT_INDEX_FILE"):
            with patch.dict(os.environ, {name: str(self.repo / ".git")}), \
                    patch("subprocess.check_output") as execute, self.assertRaises(SystemExit):
                git("rev-parse", "HEAD")
            execute.assert_not_called()

    def test_docs_and_other_crates_never_contact_windows(self):
        self.commit("slint-experiment/notes.md")
        tip = self.commit("suflyor-tts/src/main.rs")
        result = self.command(self.tip, tip)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("No Slint checkpoint", result.stdout)

    def test_dependency_changes_skip_transport_even_with_ui_edits(self):
        for name in ("slint-experiment/Cargo.toml", "slint-experiment/Cargo.lock",
                     "overlay-backend/Cargo.toml", "suflyor-wsola/src/lib.rs", "vendor/a/src/lib.rs"):
            with self.subTest(name=name):
                before = self.git("rev-parse", "HEAD")
                self.commit(f"slint-experiment/ui/{before}.slint")
                tip = self.commit(name)
                result = self.command(before, tip)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("Dependency inputs changed", result.stdout)
                self.assertIn("No tests ran.", result.stdout)
                self.assertEqual(self.command(before, tip, "--list-only").stdout, result.stdout)

    def test_busy_worker_does_not_start_another_job(self):
        helper = self.repo.parent / ".local/share/suflyor-win/bin/work.py"
        helper.parent.mkdir(parents=True)
        helper.write_text("from pathlib import Path\nSTATE = Path(__file__).parent\n")
        with (helper.parent / "control.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            result = self.command(self.base, self.tip)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Windows worker busy", result.stderr)

    def test_exact_bundle_remote_failure_and_cleanup(self):
        prepare = runpy.run_path(str(self.helper))["prepare"]
        for have_base in ("yes", "no"):
            commands = []
            bundle = self.repo.parent / "probe.bundle"

            def shell(cmd):
                commands.append(cmd)
                if "Get-FileHash" in cmd:
                    return hashlib.sha256(WORKER.read_bytes()).hexdigest().upper()
                return have_base

            def scp(worker, source, destination):
                self.assertEqual(destination, "fixture:C:/Suflyor/")
                self.assertEqual(Path(worker).read_bytes(), WORKER.read_bytes())
                self.assertEqual(Path(source), Path(worker).with_suffix(".bundle"))
                shutil.copyfile(source, bundle)

            vm = dict(available=lambda: None, ps=shell, scp=scp, ALIAS="fixture", options=[])
            popen = subprocess.Popen

            def execute(args, **kwargs):
                if args[0] != "ssh":
                    return popen(args, **kwargs)
                digest = hashlib.sha256(bundle.read_bytes()).hexdigest()
                self.assertTrue(args[-1].endswith(f".py {digest} {self.tip} {self.base}"))
                self.assertIs(kwargs["stdin"], subprocess.PIPE)
                child = MagicMock()
                child.__enter__.return_value.wait.return_value = 19
                return child

            with chdir(self.repo), patch("subprocess.Popen", execute):
                self.assertEqual(prepare(vm, self.base, self.tip), 19)
            self.assertIn("Remove-Item -LiteralPath", commands[-1])
            self.assertIn("if (Test-Path -LiteralPath $file)", commands[-1])
            self.assertIn("-ErrorAction Stop", commands[-1])
            self.assertTrue(commands[-1].endswith("exit 0"))
            self.assertEqual(self.git("bundle", "list-heads", str(bundle), "HEAD"),
                             self.tip + " HEAD")
            self.assertEqual((b"-" + self.base.encode()) in bundle.read_bytes(), have_base == "yes")

    def test_worker_digest_mismatch_prevents_launch_and_cleans_both_files(self):
        prepare = runpy.run_path(str(self.helper))["prepare"]
        shell = MagicMock(side_effect=["yes", "0" * 64, ""])
        vm = dict(available=lambda: None, ps=shell, scp=MagicMock(), ALIAS="fixture")
        with chdir(self.repo), self.assertRaisesRegex(SystemExit, "digest"):
            prepare(vm, self.base, self.tip)
        cleanup = shell.call_args.args[0]
        self.assertIn("Remove-Item -LiteralPath", cleanup)
        self.assertIn(".py'", cleanup)
        self.assertIn(".bundle'", cleanup)

    def test_worker_accepts_only_a_pinned_compile_command(self):
        env = runpy.run_path(str(WORKER))
        args = ["C:/Suflyor/prep-" + "1" * 24 + ".bundle", "9" * 64, self.tip, self.base]
        setup, script = env["checkpoint"](*args)
        self.assertIn("git checkout", setup)
        self.assertNotIn("git-gate-native.ps1", setup)
        self.assertNotIn("git checkout", script)
        self.assertIn(f"prepare -Base {self.base} -PushTip {self.tip}", script)
        self.assertNotIn("gate-native.ps1 push", script)
        for i in range(len(args)):
            invalid = args.copy()
            invalid[i] += "'"
            with self.assertRaises(ValueError):
                env["checkpoint"](*invalid)
        with patch.dict(env["run"].__globals__, bind_process_tree=MagicMock(side_effect=OSError)), \
                patch("subprocess.call") as child, self.assertRaises(OSError):
            env["run"](setup, script)
        child.assert_not_called()
        with patch.dict(env["run"].__globals__, bind_process_tree=MagicMock()), \
                patch("subprocess.call", return_value=19) as child:
            self.assertEqual(env["run"](setup, script), 19)
        child.assert_called_once()

    def test_interruption_closes_input_before_waiting_for_worker(self):
        run_worker = runpy.run_path(str(self.helper))["run_worker"]
        with patch("subprocess.Popen") as start:
            ssh = start.return_value.__enter__.return_value

            def wait(timeout):
                if timeout == 1800:
                    raise KeyboardInterrupt
                ssh.stdin.close.assert_called_once()
                return 1

            ssh.wait.side_effect = wait
            with self.assertRaises(KeyboardInterrupt):
                run_worker(dict(options=[], ALIAS="fixture"), "fixture.py", "9" * 64, self.tip, self.base)
            self.assertEqual(ssh.wait.call_count, 2)
            ssh.kill.assert_not_called()


if __name__ == "__main__":
    unittest.main()
