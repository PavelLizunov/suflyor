# Automatic and queued question detection on Omarchy

Baseline `6cc25a949e287fe96f9133fa8f06e74f5b9f1404`. Tested source `fb3dea542cde2bfd11445e66bc6e7c9f107d12ed`. Local CPU checks used one core, one Cargo job, one test thread, incremental builds off and nice 18. The public T-Decision 0.8B model was verified against both pinned hashes in `models.rs`. The classifier ran on CPU with one inference thread and llama-server b12930.

## Replay

Each row counts windows where a question, task or follow-up was ready to answer. A false trigger includes a premature answer on an unfinished turn. Calls include follow-up tile matching. The 88 windows include 38 repeats with question marks removed. They are synthetic, correlated cases and do not estimate the error rate of an actual meeting.

| Detector | Input | Ready / expected | False / negatives | Early / incomplete | Calls |
|---|---|---:|---:|---:|---:|
| Auto rules | Original | 27/27 | 4/11 | 2/4 | 0 |
| Auto rules | No question marks | 21/27 | 2/11 | 1/4 | 0 |
| Auto rules | Pauses and clarifications | 7/7 | 3/5 | 3/4 | 0 |
| Auto rules | Combined | 55/61 | 9/27 | 6/12 | 0 |
| Hybrid | Original | 22/27 | 0/11 | 0/4 | 37 |
| Hybrid | No question marks | 21/27 | 0/11 | 0/4 | 39 |
| Hybrid | Pauses and clarifications | 4/7 | 0/5 | 0/4 | 7 |
| Hybrid | Combined | 47/61 | 0/27 | 0/12 | 83 |
| Model only | Original | 22/27 | 1/11 | 1/4 | 50 |
| Model only | No question marks | 21/27 | 1/11 | 1/4 | 46 |
| Model only | Pauses and clarifications | 4/7 | 2/5 | 2/4 | 12 |
| Model only | Combined | 47/61 | 4/27 | 4/12 | 108 |
| Queue rules | Original | 24/27 | 1/11 | 0/4 | 0 |
| Queue rules | No question marks | 19/27 | 0/11 | 0/4 | 0 |
| Queue rules | Pauses and clarifications | 7/7 | 0/5 | 0/4 | 0 |
| Queue rules | Combined | 50/61 | 1/27 | 0/12 | 0 |

To repeat, concatenate the `semantic-routing-eval.ndjson` windows, a copy with every `?` removed from `current` only, and `semantic-hybrid-turns.ndjson` in that order. Prefix IDs by group. Run `semantic_cli --rules-only <input>`, then `semantic_cli --hybrid <server> <prepared-model> <patched-sha256> <input> --threads 1` and the same command with `--model`. Use `auto_rules` for direct automatic rules and `ready` for all other rows. Direct rules see the current fragment. The queue and hybrid use supplied preceding fragments. The model-only comparison is offline. Replay measures eligibility before quota, generation cost, or provider availability.

The hybrid accepted the contextual short clarification and the three task regressions db-02, design-01 and english-02. It withheld two unpunctuated prompts in the additional set. The example request was classified as incomplete and the index question did not clear the confidence threshold. A missed prompt is possible even if its route label is correct. Clear standalone questions can bypass the model. Ambiguous fallback results remain available for review in the queue and do not issue automatic requests.

## Checks

- The backend suite passed 1074 library tests and the no-window guard, with 5 ignored. Tests cover short prompts, noise, joined turns, forced cuts, fallback, expiry and duplicate delivery.
- The remote-ui run covered the host library, overlay-host, settings_reset_guard, i18n_guard and macos_settings_guard. It passed 381 tests and skipped 4, including the test run separately below. The tests cover quota after five duplicates, long shared introductions, session change, pause, microphone exclusion, suppression and deep lock.
- Ran the opt-in `live_hybrid_joins_paused_question_and_streams_one_answer` test separately with the prepared model and server. Two synthetic transcript events followed by a duplicate ending yielded one analysis, one accepted question and one answer from a local SSE fixture. No microphone, live meeting or paid answer request.
- Regenerated the remote schema with the Slint extractor. It matched byte for byte. Regenerated the Rust bridge and Russian locale and ran both generator checks. QML lint reported five dynamic QObject style-member warnings. Both properties rendered in the shell.
- Slint UI with ui-mcp and debug metadata, isolated temporary config, 1500 by 980 virtual display, same theme, default scale and 720 by 600 window before and after. The Auto-tiles page was opened through MCP in Russian and English, in rules and local-model states, with a second view scrolled by 220 in the local-model state.
- Same two languages and detector choices in the live Omarchy shell with the actual QML settings tab, a synthetic service and 690-pixel tab width. Compared baseline and candidate under the same shell theme. Captures used synthetic data and were retained locally. The temporary fixture was removed. The installed app stayed stopped.
- No Windows or macOS build, release, real call, Vision route or global shortcut testing. Unverified shortcuts are F1, F3, F4, F6, F7, F8, Shift+F8, Ctrl+F8, F9, Shift+F9, Shift+Alt+1, Shift+Alt+2, Shift+Alt+3, Super+F9 and Super+Shift+F9 (both press and release), and Super+F10.
