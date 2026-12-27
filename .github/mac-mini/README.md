# Mac mini checks for Suflyor

The public repository has no self-hosted runner. An Ubuntu job with read-only access
offers work to a private controller. The controller uses its own installed code and
the GitHub API. No public endpoint or CI SSH secret is needed.

## Routing

- The default is the existing hosted macOS matrix. Set the repository variable
  `SUFLYOR_MAC_MINI=1` after installing and testing the controller and worker.
  Unset it or change it to `0` to use the hosted matrix for new jobs.
- For the owner's same-repository PRs, pushes to master, stable tags and manual
  checks of `master` and `codex/*`, a controller can reserve a free Mac. Forks, other actors,
  Dependabot, explicit DMG packaging and the separate published RC smoke tests
  stay on GitHub. Documentation-only changes still skip platform builds.
- The controller checks the repository and workflow IDs, the original and
  triggering accounts, the active job, attempt, source and current ref. For PRs
  it checks ownership, both repositories, base, head and GitHub's live merge
  commit. The worker fetches that SHA and verifies its parents before checkout.
- The offer expires after 75 seconds. An unavailable or busy worker cannot claim.
  After the controller posts a pending commit status, the job must acknowledge
  by entering the verification step before any checkout begins. A local failure,
  timeout, cancellation or changed source blocks the gate. Rerun the failed
  jobs to obtain a fresh attempt. Never promote a pending job by hand.
- The read-only job accepts the owner's status for this run, attempt, SHA and
  tier only. The controller rechecks the active job and source before publishing
  a result. The required `gate` accepts exactly one complete macOS path,
  together with the existing Windows, Linux and validation results.

## Installation and maintenance

Install reviewed files from a fixed revision. The systemd controller is a single
instance on a trusted Linux host with Python 3.12+, an existing GitHub CLI login
as the repository owner, Actions/PR and repository read access, and commit status
write access. Keep the installation outside any checkout. The Mac uses only
public HTTPS Git fetches and needs no GitHub login.

1. On Apple Silicon, provide Swift 6.3.3 in `~/suflyor-toolchains/swift-6.3.3`,
   Rust 1.97.1 with rustfmt and Clippy under rustup, and Apple developer tools
   with Metal. Install `worker.py` under `~/.local/lib/suflyor-mac-ci/`.
   Create `~/suflyor-gates/mac-mini-ci/` with a dedicated `target` directory
   or symlink to an existing build volume. Allow space for SwiftPM in the
   checkout and Cargo on the target volume. The worker refuses a missing
   volume, active builds or models, or less than 40% free memory. A running
   native gate or DMG build counts as busy even between compiler invocations.
   Run `/usr/bin/python3 -I ~/.local/lib/suflyor-mac-ci/worker.py --check`
   when idle. Exit 0 indicates readiness, 2 indicates insufficient capacity.
2. Install `bridge.py` and `controller.py` under `~/.local/lib/suflyor-mac-ci/`
   on Linux. Run `python3 controller.py` there to check GitHub access without
   starting jobs. Put `SUFLYOR_MAC_WORKER=<trusted SSH alias>` in the private
   file `~/.config/suflyor-mac-ci/worker`. Verify batch SSH with host key
   checking enabled. Install the service under `~/.config/systemd/user/`,
   reload the user manager and enable it with `systemctl --user enable --now
   suflyor-mac-ci.service`. The user manager must remain available after logout.
3. Check the journal for the run ID, attempt, revision, tree and exit code.
   The Mac keeps the private build log and result in its dedicated directory
   as `<run>.<attempt>.log` and `<run>.<attempt>.json`. The worker serializes
   reservations with a file lock. Never reuse another task's checkout or logs.
4. To update or remove the service, disable the repository variable first,
   let any active gate finish, and stop the user service. Deploy the reviewed
   files together before re-enabling. On restart the controller marks an
   interrupted pending reservation as an error. For a day it also checks for
   a successful hosted retry of a failed run. The status summary can reflect
   that retry only after both hosted macOS jobs and the gate pass. The hosted
   summary cannot substitute for a local receipt. If the service remains down,
   the job times out and requires a fresh attempt.
