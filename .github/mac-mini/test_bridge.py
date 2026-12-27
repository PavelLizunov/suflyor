"""Offline tests. Never contact a runner, GitHub or SSH."""
import fcntl
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import call, patch, Mock

import bridge
import controller as ci
import worker


HEAD, BASE, MERGE = "a" * 40, "b" * 40, "c" * 40
OWNER = {"id": bridge.OWNER_ID}
REPO = {"id": bridge.REPO_ID, "owner": OWNER}
TICKET = bridge.Ticket(123, 2, HEAD, MERGE, False)
RUN = dict(id=123, run_attempt=2, head_sha=HEAD, head_branch="codex/test",
           repository=REPO, head_repository=REPO, actor=OWNER, triggering_actor=OWNER,
           workflow_id=ci.WORKFLOW, path=".github/workflows/ci.yml",
           status="in_progress", event="pull_request")
PR = dict(state="open", user=OWNER, head=dict(ref="codex/test", repo=REPO, sha=HEAD),
          base=dict(ref="master", repo=REPO, sha=BASE), merge_commit_sha=MERGE)
OFFER = f"Mac mini offer {MERGE} false 9"


class Routing(unittest.TestCase):
    def test_trust_requires_own_repository_workflow_and_both_actors(self):
        self.assertTrue(ci.trusted(RUN))
        foreign = {"id": 1}
        for change in (dict(head_repository=foreign), dict(head_repository=None),
                       dict(actor=foreign), dict(triggering_actor=foreign),
                       dict(repository=foreign), dict(workflow_id=1), dict(path="other"),
                       dict(status="completed"), dict(event="pull_request_target")):
            with self.subTest(change=change):
                self.assertFalse(ci.trusted({**RUN, **change}))

    def test_merge_must_be_live_and_owned(self):
        with patch.object(ci, "api", return_value=PR) as api:
            self.assertEqual(ci.source(RUN, TICKET, 9), [BASE, HEAD])
            api.assert_called_once_with("pulls/9")
            for change in (dict(state="closed"), dict(user={"id": 7}), dict(merge_commit_sha=HEAD),
                           dict(head=dict(PR["head"], sha=MERGE)), dict(base=dict(PR["base"], ref="other")),
                           dict(head=dict(PR["head"], repo={"id": 1}))):
                api.return_value = {**PR, **change}
                with self.assertRaises(ValueError):
                    ci.source(RUN, TICKET, 9)
            api.return_value = PR
            for change in (dict(id=999), dict(run_attempt=1), dict(head_sha=MERGE)):
                with self.assertRaises(ValueError):
                    ci.source(dict(RUN, **change), TICKET, 9)
            with self.assertRaises(ValueError):
                ci.source(RUN, bridge.Ticket(123, 2, HEAD, MERGE, True), 9)

    def test_push_and_manual_require_current_ref_and_correct_tier(self):
        with patch.object(ci, "api", return_value={"object": {"type": "commit", "sha": HEAD}}) as api:
            regular = bridge.Ticket(123, 2, HEAD, HEAD, False)
            full = bridge.Ticket(123, 2, HEAD, HEAD, True)
            master = dict(RUN, head_branch="master", event="push")
            stable = dict(master, head_branch="v1.2.3")
            self.assertEqual(ci.source(master, regular, 0), [])
            api.assert_called_with("git/ref/heads/master")
            self.assertEqual(ci.source(stable, full, 0), [])
            api.assert_called_with("git/ref/tags/v1.2.3")
            self.assertEqual(ci.source(dict(RUN, event="workflow_dispatch"), full, 0), [])
            api.assert_called_with("git/ref/heads/codex/test")
            for branch in ("dependabot/cargo", "someone-else"):
                with self.assertRaises(ValueError):
                    ci.source(dict(RUN, event="workflow_dispatch", head_branch=branch), full, 0)
            with self.assertRaises(ValueError):
                ci.source(stable, regular, 0)
            api.return_value = {"object": {"type": "commit", "sha": MERGE}}
            with self.assertRaises(ValueError):
                ci.source(master, regular, 0)

    def test_only_owner_status_for_this_attempt_merge_and_tier(self):
        status = dict(creator=OWNER, context=bridge.CONTEXT, target_url=TICKET.url,
                      description=TICKET.description, state="success")
        with patch.object(bridge, "api") as api:
            api.return_value = [dict(status, **change) for change in (
                dict(creator=None), dict(creator={"id": 1}), dict(context="gate"),
                dict(target_url=TICKET.url[:-1] + "1"),
                dict(description=TICKET.description.replace(MERGE, HEAD)),
                dict(description=TICKET.description.replace("Targeted", "Full")))]
            self.assertIsNone(TICKET.state())
            api.return_value += [dict(status, state="pending"), status]
            self.assertEqual(TICKET.state(), "pending")
            api.return_value.insert(0, status)
            self.assertEqual(TICKET.state(), "success")

    def test_hosted_retry_requires_real_success_on_both_parts_and_gate(self):
        record = Mock()
        record.read_text.return_value = json.dumps(vars(TICKET))
        run = dict(RUN, run_attempt=3, conclusion="success")
        with patch.object(ci, "api") as api, patch.object(bridge.Ticket, "state", return_value="error"):
            for names in (["gate"], ["macos (mlx)", "macos (rust)"], ["macos (mlx)", "macos (rust)", "gate"]):
                api.reset_mock()
                jobs = [dict(name=n, conclusion="success") for n in names]
                api.side_effect = [run, {"jobs": jobs}, {}]
                ci.check_hosted_retry(record)
                self.assertEqual(api.call_count, 3 if len(names) == 3 else 2)
            self.assertNotEqual(api.call_args.args[1]["description"], TICKET.description)
            api.reset_mock()
            api.side_effect = [dict(run, head_sha=MERGE)]
            ci.check_hosted_retry(record)
            api.assert_called_once()

    def test_cloud_only_before_claim(self):
        with patch.object(bridge.Ticket, "state") as state:
            state.return_value = None
            self.assertEqual(bridge.wait(TICKET, True, 0), "route=cloud")
            state.return_value = "pending"
            self.assertEqual(bridge.wait(TICKET, True, 0), "route=mini")
            with self.assertRaises(TimeoutError):
                bridge.wait(TICKET, False, 0)
            state.return_value = "success"
            self.assertEqual(bridge.wait(TICKET, False, 0), "verified=true")
            for value in ("failure", "error", "cancelled", "", None):
                state.return_value = value
                with self.assertRaises(RuntimeError):
                    bridge.wait(TICKET, False, 0)


class Handshake(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.active = Path(tmp.name) / "active.json"
        self.mock(ci, "ACTIVE", self.active)
        self.mock(ci, "api", return_value=RUN)
        self.mock(ci, "source", return_value=[BASE, HEAD])
        self.mock(ci.select, "select", return_value=([1], [], []))
        self.state = self.mock(bridge.Ticket, "state", side_effect=[None, "pending"])
        self.phase = self.mock(ci, "phase", side_effect=[OFFER, ci.VERIFY, ci.VERIFY])
        self.post = self.mock(ci, "publish")
        self.mac = self.mock(ci, "reserve").return_value.__enter__.return_value
        self.mac.wait.return_value = 0
        self.mac.stdin = io.StringIO()

    def mock(self, obj, attr, *args, **kwargs):
        p = patch.object(obj, attr, *args, **kwargs)
        self.addCleanup(p.stop)
        return p.start()

    def run_job(self, **overrides):
        proof = dict(name="123.2", sha=MERGE, parents=[BASE, HEAD], full=False,
                     exit=0, tree="d"*40, stage="complete")
        self.mac.stdout = io.StringIO("ready\n" + json.dumps({**proof, **overrides}) + "\n")
        ci.execute(RUN, 456, TICKET, 9, OFFER)

    def test_publishes_only_after_verification(self):
        self.run_job()
        self.assertEqual(self.post.call_args_list, [call(TICKET, "pending"), call(TICKET, "success")])
        self.assertFalse(self.active.exists())

    def test_failure_blocks_without_cloud_retry(self):
        self.run_job(exit=1)
        self.post.assert_called_with(TICKET, "failure")

    def test_no_worker_never_claims(self):
        ci.select.select.return_value = ([], [], [])
        self.run_job()
        self.post.assert_not_called()

    def test_duplicate_never_launches(self):
        self.state.side_effect = ["pending"]
        self.run_job()
        ci.reserve.assert_not_called()

    def test_cancel_before_ack_and_recover(self):
        self.phase.side_effect = [OFFER, ValueError("cancelled")]
        with self.assertRaises(ValueError):
            self.run_job()
        self.assertNotIn("go\n", self.mac.stdin.getvalue())
        self.assertTrue(self.active.is_file())
        ci.recover()
        self.post.assert_called_with(TICKET, "error")
        self.assertFalse(self.active.exists())

    def test_mismatched_proof_cannot_pass(self):
        with self.assertRaises(ValueError):
            self.run_job(sha=HEAD)
        self.post.assert_called_once_with(TICKET, "pending")

    def test_changed_base_after_completion(self):
        ci.source.side_effect = [[BASE, HEAD], [BASE, HEAD], [MERGE, HEAD]]
        with self.assertRaises(ValueError):
            self.run_job()
        self.post.assert_called_once_with(TICKET, "pending")


class Worker(unittest.TestCase):
    def test_reservation_is_exclusive_and_one_use(self):
        job = dict(name="123.2", sha=MERGE, parents=[BASE, HEAD], full=False)
        with tempfile.TemporaryDirectory() as tmp, patch.object(worker, "ROOT", Path(tmp)), \
                patch.object(worker, "ready", return_value=True) as ready:
            with (Path(tmp)/"lock").open("a") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                worker.run(job)
            (Path(tmp)/"123.2.log").touch()
            worker.run(job)
            ready.assert_not_called()
            for change in (dict(name="../log"), dict(sha="master"), dict(parents=[HEAD]), dict(full="false")):
                with self.assertRaises(ValueError):
                    worker.run(dict(job, **change))

    def test_one_gate_covers_both_parts_and_forwards_full(self):
        with patch.object(worker.subprocess, "Popen") as start:
            start.return_value.poll.return_value = 0
            for full in (True, False):
                worker.gate(full, None)
                self.assertEqual(start.call_args.args[0], ["bash", "scripts/git-gate-macos.sh"]
                                 + (["--full"] if full else []))

    def test_kill_remaining_children_even_if_shell_already_exited(self):
        process = Mock(pid=555)
        process.poll.return_value = 0
        with patch.object(worker.os, "killpg") as kill, patch.object(worker.time, "sleep"):
            worker.stop(process)
            self.assertEqual(kill.call_args_list[0], call(555, worker.signal.SIGTERM))
            kill.assert_called_with(555, worker.signal.SIGKILL)
            process.wait.assert_called_once()

    def test_between_compiler_invocations_and_unknown_process_state_are_busy(self):
        with patch.object(worker.platform, "system", return_value="Darwin"), \
                patch.object(worker.platform, "machine", return_value="arm64"), \
                patch.object(worker.subprocess, "run") as probe, patch.object(worker, "check") as check:
            for code in (0, 2, 3):
                probe.return_value.returncode = code
                self.assertFalse(worker.ready())
            self.assertEqual(probe.call_args.args[0][:2], ["pgrep", "-f"])
            check.assert_not_called()

    def test_memory_and_busy_process_guard(self):
        with patch.object(worker.platform, "system", return_value="Darwin"), \
                patch.object(worker.platform, "machine", return_value="arm64"), \
                patch.object(worker.subprocess, "run", return_value=Mock(returncode=1)), \
                patch.object(worker, "check") as check, patch.object(worker, "TARGET") as target, \
                patch.object(worker, "SWIFT"), patch.object(worker.shutil, "disk_usage") as space:
            target.is_dir.return_value = True
            space.return_value = Mock(free=10 * 2**30)
            for proc, free, expected in (("swift-build", 80, False), ("cargo", 80, False),
                                         ("idle", 39, False), ("idle", 40, True)):
                check.side_effect = [proc, f"System-wide memory free percentage: {free}%", "rustc 1.97.1 (test)"]
                self.assertEqual(worker.ready(), expected)
