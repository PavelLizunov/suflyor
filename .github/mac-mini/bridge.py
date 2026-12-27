"""Read-only half of the Mac mini handshake. Also installed on the trusted controller."""
import json
import os
import re
import subprocess
import sys
import time
from dataclasses import dataclass

REPO = "PavelLizunov/suflyor"
REPO_ID = 1249322771
OWNER_ID = 87985653
CONTEXT = "macOS / native checks"
SHA = r"[0-9a-f]{40}"


def api(path, data=None):
    cmd = ["gh", "api", "--hostname", "github.com", f"repos/{REPO}/{path}"]
    if data is not None:
        cmd += ["--method", "POST", "--input", "-"]
    return json.loads(subprocess.check_output(
        cmd, input=None if data is None else json.dumps(data).encode(),
        timeout=15, stderr=subprocess.DEVNULL,
    ))


@dataclass(frozen=True)
class Ticket:
    run: int
    attempt: int
    head: str  # commit carrying the status
    sha: str   # commit actually tested (the merge commit for a PR)
    full: bool

    def __post_init__(self):
        if (self.run <= 0 or self.attempt <= 0 or type(self.full) is not bool
                or not all(re.fullmatch(SHA, value) for value in (self.head, self.sha))):
            raise ValueError("invalid Mac mini ticket")

    @property
    def url(self):
        return f"https://github.com/{REPO}/actions/runs/{self.run}/attempts/{self.attempt}"

    @property
    def description(self):
        return f"{'Full' if self.full else 'Targeted'} macOS checks on {self.sha}"

    def state(self, *, latest=False):
        # GitHub returns newest first. An earlier attempt, a different merge
        # of this head, and a workflow token are not the controller's answer.
        entries = api(f"commits/{self.head}/statuses?per_page=100")
        for item in entries:
            if item["context"] != CONTEXT:
                continue
            if (item["target_url"] == self.url and item["description"] == self.description
                    and (item.get("creator") or {}).get("id") == OWNER_ID):
                return item["state"]
            if latest:
                break
        return None


def wait(ticket, claim, timeout):
    deadline = time.monotonic() + timeout
    while True:
        state = ticket.state()
        if claim and state == "pending":
            return "route=mini"
        if not claim and state == "success":
            return "verified=true"
        if (claim and state is not None) or (not claim and state != "pending"):
            raise RuntimeError("Mac mini returned a failed or inconsistent result")
        if time.monotonic() >= deadline:
            if claim:
                # The controller cannot start until it sees the next step
                # in progress. A late reservation cannot launch a second build.
                return "route=cloud"
            raise TimeoutError("Mac mini stopped responding after reservation")
        time.sleep(5 if claim else 10)


if __name__ == "__main__":
    env = os.environ
    if sys.argv[1:] not in (["offer"], ["wait"]) or env["FULL_GATE"] not in ("true", "false"):
        raise SystemExit("invalid Mac mini request")
    ticket = Ticket(int(env["GITHUB_RUN_ID"]), int(env["GITHUB_RUN_ATTEMPT"]),
                    env["HEAD_SHA"], env["GITHUB_SHA"], env["FULL_GATE"] == "true")
    offer = sys.argv[1] == "offer"
    result = wait(ticket, offer, 75 if offer else 65 * 60)
    with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        print(result, file=output)
    print(f"macOS {ticket.sha}: {result}")
