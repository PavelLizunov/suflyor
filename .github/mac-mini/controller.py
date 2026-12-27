"""Trusted controller installed on a private host. Never import code from a CI checkout."""
import argparse
from dataclasses import asdict
import datetime as dt
import json
import os
from pathlib import Path
import re
import select
import subprocess
import time
from urllib.parse import quote

from bridge import CONTEXT, OWNER_ID, REPO, REPO_ID, SHA, Ticket, api

WORKFLOW = 295839485
OFFER = re.compile(rf"Mac mini offer ({SHA}) (true|false) ([0-9]+)")
VERIFY = "Verify Mac mini result"
ACTIVE = Path.home() / ".local" / "state" / "suflyor-mac-ci" / "active.json"


def require(value):
    if not value:
        raise ValueError("job identity or state changed")


def trusted(run):
    return (run["workflow_id"] == WORKFLOW and run["path"] == ".github/workflows/ci.yml"
            and run["repository"]["id"] == REPO_ID and run["repository"]["owner"]["id"] == OWNER_ID
            and (run.get("head_repository") or {}).get("id") == REPO_ID
            and run["actor"]["id"] == OWNER_ID and (run.get("triggering_actor") or {}).get("id") == OWNER_ID
            and run["status"] == "in_progress" and run["event"] in ("pull_request", "push", "workflow_dispatch"))


def source(run, ticket, number):
    """Check the source again after the gate. A job name is only a hint."""
    require(trusted(run) and (run["id"], run["run_attempt"], run["head_sha"])
            == (ticket.run, ticket.attempt, ticket.head))
    branch = run["head_branch"]
    require(not branch.lower().startswith("dependabot/"))
    if run["event"] == "workflow_dispatch":
        require(branch == "master" or branch.startswith("codex/"))
    if run["event"] == "pull_request":
        require(number > 0 and not ticket.full)
        pr = api(f"pulls/{number}")
        head, base = pr["head"], pr["base"]
        require(pr["state"] == "open" and pr["user"]["id"] == OWNER_ID
                and head["repo"]["id"] == base["repo"]["id"] == REPO_ID
                and head["ref"] == branch and head["sha"] == ticket.head
                and base["ref"] == "master" and pr["merge_commit_sha"] == ticket.sha)
        return [base["sha"], head["sha"]]

    require(number == 0 and ticket.head == ticket.sha)
    if run["event"] == "push" and branch != "master":
        require(ticket.full and re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", branch))
        ref = api(f"git/ref/tags/{branch}")["object"]
        if ref["type"] == "tag":
            ref = api(f"git/tags/{ref['sha']}")["object"]
    else:
        require(run["event"] == "workflow_dispatch" or not ticket.full)
        ref = api("git/ref/heads/" + quote(branch))["object"]
    require(ref["type"] == "commit" and ref["sha"] == ticket.head)
    return []


def active_step(job):
    steps = [s for s in job["steps"] if s["status"] == "in_progress"]
    return steps[0] if len(steps) == 1 else {}


def phase(job_id, ticket):
    job = api(f"actions/jobs/{job_id}")
    require(job["run_id"] == ticket.run and job["run_attempt"] == ticket.attempt
            and job["status"] == "in_progress" and job["name"] == "macos-local")
    return active_step(job).get("name")


def publish(ticket, state):
    response = api(f"statuses/{ticket.head}", {
        "context": CONTEXT, "state": state, "description": ticket.description, "target_url": ticket.url,
    })
    require(response["creator"]["id"] == OWNER_ID and response["state"] == state)
    print(f"{ticket.run}.{ticket.attempt} {ticket.sha} {state}", flush=True)
    failed = ACTIVE.with_name(f"{ticket.run}.failed")
    if state in ("failure", "error"):
        failed.write_text(json.dumps(asdict(ticket)))
    elif state == "success":
        failed.unlink(missing_ok=True)


def check_hosted_retry(record):
    # Only a fresh, successful hosted rerun can replace the red summary.
    # This status has a different description and cannot serve as local proof.
    old = Ticket(**json.loads(record.read_text()))
    run = api(f"actions/runs/{old.run}")
    if run["run_attempt"] <= old.attempt or run["conclusion"] != "success":
        return
    if run["head_sha"] == old.head and old.state(latest=True) in ("failure", "error"):
        attempt = run["run_attempt"]
        jobs = api(f"actions/runs/{old.run}/attempts/{attempt}/jobs?per_page=100")["jobs"]
        passed = {j["name"] for j in jobs if j["conclusion"] == "success"}
        if {"macos (rust)", "macos (mlx)", "gate"} <= passed:
            api(f"statuses/{old.head}", {
                "context": CONTEXT, "state": "success", "description": "Hosted macOS checks passed on retry",
                "target_url": f"https://github.com/{REPO}/actions/runs/{old.run}/attempts/{attempt}",
            })
    record.unlink()


def recover():
    # A disconnected worker stops its owned process group. Never turn an
    # interrupted reservation into a pass or run it a second time.
    if ACTIVE.exists():
        ticket = Ticket(**json.loads(ACTIVE.read_text()))
        if ticket.state() == "pending":
            publish(ticket, "error")
        ACTIVE.unlink()


def reserve():
    host = os.environ["SUFLYOR_MAC_WORKER"]
    require(re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9.-]*", host))
    return subprocess.Popen([
        "ssh", "-T", "-oBatchMode=yes", "-oStrictHostKeyChecking=yes", "-oForwardAgent=no",
        "-oClearAllForwardings=yes", "-oConnectTimeout=6", "-oServerAliveInterval=10",
        "-oServerAliveCountMax=3", host, "/usr/bin/python3 -I .local/lib/suflyor-mac-ci/worker.py",
    ], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)


def execute(run, job_id, ticket, number, offer):
    parents = source(run, ticket, number)
    request = {"name": f"{ticket.run}.{ticket.attempt}", "sha": ticket.sha,
               "parents": parents, "full": ticket.full}
    if ticket.state() is not None:
        return
    with reserve() as mac:
        print(json.dumps(request), file=mac.stdin, flush=True)
        if not select.select([mac.stdout], [], [], 15)[0] or mac.stdout.readline() != "ready\n":
            print(f"{request['name']} Mac unavailable before reservation", flush=True)
            return
        require(phase(job_id, ticket) == offer)
        tmp = ACTIVE.with_suffix(".tmp")
        tmp.write_text(json.dumps(asdict(ticket)))
        tmp.replace(ACTIVE)
        publish(ticket, "pending")
        # A response after the offer window does not authorize a local build.
        deadline = time.monotonic() + 60
        while phase(job_id, ticket) != VERIFY:
            require(time.monotonic() < deadline)
            time.sleep(3)
        require(source(api(f"actions/runs/{ticket.run}"), ticket, number) == parents)
        print("go", file=mac.stdin, flush=True)
        deadline = time.monotonic() + 60 * 60
        while not select.select([mac.stdout], [], [], 15)[0]:
            require(time.monotonic() < deadline and phase(job_id, ticket) == VERIFY)
        proof = json.loads(mac.stdout.readline(2048))
        require(mac.wait(timeout=15) == 0 and all(proof[k] == v for k, v in request.items())
                and proof["stage"] == "complete" and re.fullmatch(SHA, proof["tree"])
                and type(proof["exit"]) is int)
    require(phase(job_id, ticket) == VERIFY)
    require(source(api(f"actions/runs/{ticket.run}"), ticket, number) == parents)
    require(ticket.state() == "pending")
    print(f"{request['name']} tree={proof['tree']} exit={proof['exit']}", flush=True)
    publish(ticket, "success" if proof["exit"] == 0 else "failure")
    ACTIVE.unlink()


def scan(done):
    runs = api(f"actions/workflows/{WORKFLOW}/runs?status=in_progress&per_page=100")["workflow_runs"]
    done.intersection_update((r["id"], r["run_attempt"]) for r in runs)
    for run in runs:
        key = (run["id"], run["run_attempt"])
        if key in done or not trusted(run):
            continue
        jobs = api(f"actions/runs/{key[0]}/attempts/{key[1]}/jobs?per_page=100")["jobs"]
        for job in jobs:
            if job["name"] != "macos-local" or job["status"] != "in_progress":
                continue
            step = active_step(job)
            match = OFFER.fullmatch(step.get("name", ""))
            if not match:
                continue
            done.add(key)
            # Leave a margin for GitHub to deliver the reservation.
            age = dt.datetime.now(dt.timezone.utc) - dt.datetime.fromisoformat(step["started_at"])
            if not -5 <= age.total_seconds() <= 40:
                continue
            sha, full, number = match.groups()
            ticket = Ticket(*key, run["head_sha"], sha, full == "true")
            execute(run, job["id"], ticket, int(number), step["name"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serve", action="store_true", help="accept trusted CI jobs (default: inspect only)")
    args = parser.parse_args()
    require(json.loads(subprocess.check_output(["gh", "api", "--hostname", "github.com", "user"]))["id"] == OWNER_ID)
    require(api(f"actions/workflows/{WORKFLOW}")["path"] == ".github/workflows/ci.yml")
    print(f"Controller ready for {REPO}", flush=True)
    if not args.serve:
        return
    os.umask(0o077)
    ACTIVE.parent.mkdir(parents=True, exist_ok=True)
    done = set()
    maintenance = 0
    while True:
        try:
            recover()
            scan(done)
            if time.monotonic() >= maintenance:
                maintenance = time.monotonic() + 60
                for record in ACTIVE.parent.glob("*.failed"):
                    if time.time() - record.stat().st_mtime > 86400:
                        record.unlink()
                    else:
                        check_hosted_retry(record)
        except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as exc:
            print(f"Cannot confirm Mac mini job ({type(exc).__name__})", flush=True)
        time.sleep(12)


if __name__ == "__main__":
    main()
