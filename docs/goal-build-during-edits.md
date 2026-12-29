# Preparing Windows checks during edits

The developer can spend part of the editing interval compiling at a saved
checkpoint. The final native gate must still select its tests from the real
base and tip, stage the correct DirectML runtime and execute all selected
checks on that tip. Preparation must never count as a successful gate.

Scope is the developer build path on a reserved Windows worker. Keep the
separate manifests, feature sets, native libraries, CI and release policy.
Use the existing Cargo commands. Keep the native output on its original
machine and path. Limit preparation to one explicitly requested operation
with no file watcher or persistent service.

Compare the last three edits in the archive changes ending at `b2098ae6`
with a clean build, then use the untouched model picker sequence ending at
`c3bddd96`. Check generated code, translations, options, version inputs,
native staging, interruption and simultaneous use. Record delays, extra
work and a losing case. Skip preparation if it cannot help.

## Running a development check

Use one saved checkpoint while more edits are expected. This is useful when
the remaining edits are outside the Windows build or many dependencies are
missing. Skip it for a quick change, an already built tip or a busy worker.
There is no background service or save hook.

On a Linux controller with the local Windows worker, save the comparison base
before editing. The checkpoint must include the preparation scripts. Select
the real base of the task, even if the branch later contains several commits.

```bash
base=$(git rev-parse origin/master)
point=$(git rev-parse HEAD)
python3 scripts/prepare-windows.py --list-only --base "$base" --sha "$point"
suflyor-win start
python3 scripts/prepare-windows.py --base "$base" --sha "$point"
```

If the list says to skip preparation, go straight to the ordinary gate once
the final commit is ready. Run the start and preparation commands only
when the checkpoint contains work to precompile. Both the controller and
the Windows preparation stage skip changes to the Slint manifest or lockfile,
the backend manifest, suflyor-wsola and vendor. The ordinary push gate has
no new exclusions.

The command runs in the foreground in a separate terminal. Keep editing
locally. Only committed files travel to Windows. If the VM already has the
base, only the Git delta travels. The helper requires the standard
`suflyor-win` worker and a checkout initialized by an ordinary gate. It uses
the same worker lock, Windows mutex, native target and Rust version. It stops
after a single preparation, with a 25 minute limit for the remote command.
A busy, dirty or uninitialized worker is a reason to skip preparation.
After an interruption wait for the worker to become available. Running
the ordinary gate without a successful preparation is always supported.

After committing the final edit, use the original comparison base.

```bash
final=$(git rev-parse HEAD)
suflyor-win gate --sha "$final" --base "$base"
```

Check the returned SHA and exit status. After a lost connection use
`suflyor-win result` with the final job ID. Preparation never creates a
job receipt. Stop the VM with `suflyor-win stop` if this task started it
and it is idle. On the shared Windows worker use its normal lease and an
exclusive clean checkout. With full commit IDs the optional first step is
`powershell.exe -File scripts/git-gate-native.ps1 prepare -Base $base -PushTip $point`.
Use `-ListOnly` for inspection. Switch to the final commit only after the
process exits. Run the standard native push gate against the task base.

Only locked native Slint checks and selected test compilation are prepared.
The final invocation selects the entire range again, checks the diff,
syntax and formatting, runs Cargo, stages DirectML and executes the tests.
Keep the same path and toolchain. Use a fresh private checkout if native
outputs were moved, changed manually or cannot be trusted. Never share
the Windows target with Sherpa, the separate TeraTTS ONNX runtime, remote
UI, UI MCP, other platforms or release packaging. All other checks still
apply.

## Windows measurements

The last three archive edits in the merge at `8b16273d` were
`4255d950`, `53906ad6` and `b2098ae6` with base `5569adc8`.
The last change affected QML and the defect ledger. Cargo 1.97.1 ran on
the same Windows VM with six build jobs, no incremental compilation and
an existing package registry. Each run checked out the three revisions
in sequence. The treatment ran the Slint commands at the middle revision.
The final step was the historical targeted push gate in every case.

| Starting Slint target | Preparation, s | Wait from final checkout, s | Worker including setup and log collection, s | Separate queue, s |
| --- | ---: | ---: | ---: | ---: |
| Empty, ordinary | 0 | 713.8 | 724.2 | 205.4 |
| Empty, check only | 205.7 | 216.3 | 444.7 | 377.6 |
| Empty, prepared | 507.9 | 55.2 | 592.0 | 690.4 |
| Warm, ordinary | 0 | 231.6 | 236.3 | 391.8 |
| Warm, prepared | 211.3 | 54.8 | 284.3 | 403.3 |

One observation per row. Worker load and VM startup varied. The measured
editing intervals in Git were 597 and 1177 seconds. With the worker ready,
the preparation fit in the second interval. Waiting for a worker can consume
the entire saving. The warm comparison spent 48 more worker seconds.

Including queue and worker time, the three empty-target runs occupied
929.6, 822.3 and 1,282.4 seconds of elapsed time with no editing pauses.
For an estimate at the actual editing cadence, add any preparation overrun
to the final wait. If requested at the second commit, 690.4 s in the
queue, 24.9 s of setup and 507.9 s of compilation would have exceeded
the 1,177 s window by about 46 s. This gives a **modelled** wait of
101 s, excluding the small checkout and result retrieval costs outside
the timed phases. Real queues varied between runs.

Time from the first edit excluding the author's pauses was 714.2, 422.8
and 564.9 s for the three empty-target runs, and 231.9 and 266.5 s when
warm. The final Cargo commands compiled 423, 209 and zero crates or test
targets respectively in the empty-target comparison. With only a check
before the last edit, test compilation still took 150.1 s. Preparing
the tests as well saved a further 161.1 s of waiting, at the cost of
147.2 more worker seconds in these observations.

All five runs matched on 20 suites, 557 passing and four ignored tests by
name, generated Slint code, DirectML and all 25 executable code sections.
Raw executable hashes differ. The warm pair matched byte for byte after
excluding only the PE and debug timestamps and the CodeView PDB identifier
and age. The Slint target occupied approximately 5.06 GB. The ordinary
`suflyor-win gate` on the same historical tip also passed in a separate
checkout in 422 seconds including startup, transfer and result retrieval.
These are developer checks. They confer no release approval.

## Holdout and input checks

The 50 first-parent changes through `d01f3e51` include nine touching only
Slint among slint-experiment, overlay-backend, suflyor-tts, suflyor-teratts
and vendor. Other directories can still change. The Slint manifest directly
depends on the backend and suflyor-wsola. A standalone backend test build
has its own dependency graph and target. The backend uses ort rc.12 and
TeraTTS uses rc.13. The TTS default and CUDA builds also select different
Sherpa linkage. Sherpa 1.13.5 can accept an incomplete prebuilt directory.
Keep the packaging workflow's cleanup of that directory and of native
outputs containing absolute paths. Leave DirectML checks and copying to
the actual final gate. Never use a cache hit to skip these steps.

The held-out model picker sequence was `4cad3ba1`, `d5a0a555`, `c3bddd96`
from `0156e812`. Its third edit changed 12 lines of the settings server
tests. Later changes before the merge are outside the measurement.
Both runs started with empty build targets. They matched on 1,791 passes,
eight ignored tests, the generated Rust source, three DirectML copies,
the backend lockfile and all 25 Slint executables after the same PE masking.
Slint occupied 5.04 GB and the separate backend tree 1.81 GB.

| Case | From first edit, s | Last edit to ready, s | Worker, s | Queue, s |
| --- | ---: | ---: | ---: | ---: |
| Models, ordinary | 491.0 | 490.7 | 497.5 | 308.0 |
| Models, prepared | 544.3 | 197.6 | 570.5 | 661.6 |

Preparation took 346.2 s. At the final revision, the Slint compile check
fell from 170.4 to 4.1 s and selected test compilation from 150.2 to 13.1 s.
The complete backend check and both sets of tests still ran. Only 786 s
separated the middle and last edits. If a request started at the middle
edit and waited the observed 661.6 s, setup and preparation would overrun
that window by about 245 s. The corresponding estimated wait is 443 s.

On `b2098ae6`, changing only a nested Russian translation file changed the
generated `index.rs` even with the top directory timestamp unchanged.
Restoring the file restored the original generated hash. Setting
`SLINT_EMIT_DEBUG_INFO=1` and removing it took 64.3 s and 64.9 s of Cargo
check. The unchanged repeat took 0.87 s. Slint and the existing build
script already report these inputs to Cargo. Version text comes from
`CARGO_PKG_VERSION`. Use the actual manifest, lockfile, selected features
and target on the same machine. Keep profile, environment, toolchain and
native inputs consistent. A stale or externally modified target calls
for a fresh task checkout.

Seventeen native gate trace tests exercised the ordinary and preparation
paths, including a dependency change that skips only preparation. Nine
controller tests cover transport, a busy worker and a changed local HEAD.
A Windows SSH trial exposed a disconnect that the PowerShell console reader
missed. A dedicated Python launcher now monitors a separate pipe. It owns a
Windows Job with a non-inheritable handle. The short checkout step finishes
before the disconnect watcher starts. The compilation step checks the mutex
and checkout again. With disposable child processes, normal and failing
runs preserved codes 0 and 19. Closing the pipe returned 130 in 0.007 s,
stopped the descendant and released the mutex. A simultaneous second
owner was refused. Never obtain a release approval from a preparation.

During the first end-to-end attempt, Git consumed the checkpoint bundle
and compilation finished. The last PowerShell cleanup command attempted
to remove that bundle again. SSH returned 1 even with errors silenced.
No final job was submitted. The controller now removes only files that
still exist and propagates cleanup errors. On a failed preparation,
inspect worker activity before proceeding with the ordinary final gate.

The corrected controller ran end to end on two local fixture commits
`0fc01154` and `7f457f29`. Each differs from its original archive commit
only in the three preparation and gate scripts. The final edit is still
the same QML and ledger change. The VM waited 1,203.95 s for admission
and took 9.84 s to start. Preparation took 35.91 s including a 28,466 byte
transfer. The ordinary gate took 94.01 s from final checkout to the
verified result, including 76.2 s of native checks. Submission took
3.88 s. Worker dispatch, source handling, polling and retrieval used
the remaining 13.91 s. The final upload was 25,666,997 bytes and the
three downloaded files totalled 64,948 bytes. All five transfers together
took 1.61 s, already included above. There were no remaining preparation
files or build processes. All 561 named outcomes matched the clean run.
This tests the transport and final gate with a warm target. Neither
stage had to compile a crate. Use the paired runs above for speed comparisons.

## When preparation loses

The dependency trial started from `ba45f0ef` and used `70dea37b`,
`99a73e49` and `fa9de5a8`. The third commit failed the locked build.
Do not regenerate a lockfile in the worker or reuse an earlier success.
The next real edit, `ac0eb5a6`, fixed the lockfile 92 seconds later.
Six concurrent build jobs exhausted virtual memory on the old revision.
The comparison below uses two jobs for both variants on that fourth edit.

| Dependency change | From first edit, s | From last edit, s | Worker, s | Queue, s | Slint disk, GB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ordinary | 1219.4 | 1213.1 | 1242.6 | 872.4 | 3.92 |
| Prepared | 1898.8 | 863.5 | 1925.9 | 1361.3 | 4.72 |

The two builds finished the same 1,156 tests, ignored the same five and
matched on the backend lockfile and all three DirectML copies. Preparation
at `99a73e49` used 1,033.8 seconds. Only 621 seconds separated that point
from the correction. Even with a ready worker, waiting for the remaining
412.8 seconds of preparation would raise the effective wait to at least
1,276.2 seconds. The extra disk usage includes obsolete test artifacts.
Only 17 of 22 matching program paths had the same normalized output
and the raw generated source differed. The clean generated file was
retained as a digest only. Do not claim equivalent binaries for this case.

Two additional runs at the same commit triggered Slint generation by
updating the timestamp of the build script with its bytes unchanged.
They took 93.7 and 78.6 seconds. Four available generated files, including
these two, had four different hashes. All contained 740 translations and
1,029 references. Relative to the first file, 19, 13 and 9 references
changed number. Replacing each reference with its value and sorting the
translation table produced identical diagnostic text in all four cases.
This explains variation within the available samples. The diagnostic
comparison cannot validate a missing file or serve as a cache key.
