# Desktop UI evidence

The private baseline is release 0.43.0, commit
`69b4b23f7bc93897baa5867700efdd243cb74db7`. The branch base
`977d843114c50d1a188ed61a8238a8ae3acbcaf3` differs only in the README.
All application data is synthetic. Screenshots, pixel tables and diagnostic
logs remain private. Only the methodology and a compact record go into Git.

For comparison, match platform, language (English or Russian), scale (1),
scheme, client size, state, source of input and scroll anchor. The main
Slint settings window is 720 × 600, with 480 × 320 for the Windows minimum.
Scheme indices are 0, 1, 2, 3, 0 in each language. Omarchy uses its shell
palette and 960 × 680 for settings. Linux Slint and the component harnesses
are recorded separately. Scroll the last tab into view for the navigation
check. Compare pointer-out, hover and return, then start in Diagnostics for
four real clicks at the same height inside the Memory row.

Before the change, Windows draws the first Russian button 11 units wider
than the next and accepts a click at x=201 outside the 200-unit rail.
The navigation control and the scrollbar both occupy x=178..191.
On Windows and macOS x=179 and x=187 leave Diagnostics selected.
At x=176 and x=79 the selection changes to Memory.

## Implementation checks

The updated rail reserves the complete scrollbar hit area. Both setup
actions use the same inset. The first corrected macOS run checks all 17
sections in both languages and changes tabs only at the two positions
inside the narrower highlight. The original 790 hover trials also isolated
five targets with no visible response in all combinations. D-285 records
the affected controls.

On macOS, the archive pass at 23ecd37d followed by e2ff6b57 exercised
both storage confirmations and verified the restored synthetic recording
byte for byte. The text layout pass at 59a1af2e reached the right edge
and returned in all 20 wide code and table examples. At ed764120 all
180 narrow toolbar paging trials reached each available action.
These observations describe individual iterations. Each candidate
still requires its own platform checks.

Use the 2027-01-01 section of the defect ledger for the affected surfaces,
hypotheses and intermediate regressions. Count repeated occurrences per
screen, language, size and input path separately from root causes.
Component rendering is evidence of layout only. A successful interaction
requires the expected resulting state, including persistence where relevant.
Keep the full private comparison and any unresolved coverage gaps with the
test run.
