# Session, archive and settings checks

The Windows comparison uses the QA host with Slint debug information, the
software renderer, the default colour scheme and a clean synthetic profile.
The input revision is `1b8621822a67d5468fff387b7e7a85b2b145b572`. Both English
and Russian passes cover the 1280 × 64 bar with the system switch off, on and
off again, the 720 × 540 empty archive and 720 × 600 Settings. The basic
page and all 17 advanced pages are included. The Audio page also has a
second frame scrolled to the storage controls. The system switch is initially
off via the supported environment option. No microphone or system output
device was enumerated on this Windows worker. Test continuous audio with
synthetic chunks separately. The original worker profile was restored.

## Windows comparison

Candidate `07eedaa6f5609232529a9740d41dd403033165a3` used the same display,
scale, renderer, language, test data and scroll positions as the input. All
176 paired captures had matching window sizes. The pairs include 48 general
views, 18 archive views, 44 answer and search views, 20 selection views,
30 settings and route views and 16 capture and retry views. An extra
context-menu frame per language in the input had no counterpart and is
excluded. Separate native context-menu runs check the actual selection.

| Surface | Observed result |
|---|---|
| Bar and Settings | The switch follows off, on and off. The idle label returns after closing the input. Both languages show 13 shortcuts in Diagnostics. The basic page, all advanced pages and the scrolled controls were reviewed for clipping, spacing, translated text, selection and enabled state. |
| Archive | A synthetic set of 12 meetings and 24 turns covers scrolling, cancelling deletion, narrowing to one or zero matches and opening the transcript. A separate SQLite test reorders the list during confirmation. |
| Answers and notes | The latest phrase reaches the answer. The copied text matches 948 visible characters without the term directive. The second matching command or pattern opens its own entry. A backward selection opens the editor with exactly 102 characters and can be cancelled. |
| Screenshots | Switching off survives reopening Settings and blocks F8. Selecting the local route again produces an image request. Regeneration and a typed follow-up each send the original image exactly once. Only the typed question appears in the copied dialogue. |
| Global shortcuts | Windows input dispatched F1, F3, F4, F6, F7, F8, Shift+F8, Ctrl+F8, F9, Shift+F9 and Shift+Alt+1/2/3. Escape closed all four region selectors. The read-selection action copied the ten-character fixture. |

The targeted five-crate gate passed with 1,908 tests and eight skips on
this revision. The Hermes smoke test was also run explicitly. The offline
Windows PowerShell 5.1 checks passed on `511636dc` after the revision lookup
and listener fixture were corrected.

All capture traffic went to a local test service. OpenAI and Anthropic were
selected in Settings only. The run does not establish real model quality,
microphone or loopback performance. Images, accessibility data and synthetic
request traces remain in the private evidence directory. The implementation
PR records the final revision and platform checks.
