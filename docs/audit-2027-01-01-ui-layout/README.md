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
