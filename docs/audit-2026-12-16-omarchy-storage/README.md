# Omarchy sidebar and storage checks, 2026-12-16

The candidate was `348b2de5c7d9787b732beeee712b92feba603fff`, tree
`5d32dc9a10797e22dacaa20b89fb1424dc67b199`. The comparison used
`9953a1769d2e14f81c97df9470596b5cd7bc8a3c`. Each build and test job ran
alone on one logical CPU at nice 18, with a 14 GiB memory ceiling and one
Cargo job, one test thread and incremental compilation off.

## Recovery checks

| Scenario | Expected outcome | Observed |
|---|---|---|
| Invalid second channel during archive or restore | Keep original channels and speech mask until all copies verify | Passed with synthetic FLAC and legacy gzip data. A retry after partial publication recovered the original bytes. |
| Retention while files move | Leave busy and archived recordings and transcripts alone | Passed, including a transfer starting after the transcript scan. |
| Archive selection | Only act on the selected sessions after confirmation | Passed with three synthetic sessions. Cancel, latest two, restore one, delete audio only and delete an archived session preserved the other rows. |
| Rejected downloads | Cancel on tab change or close. Refuse changed data. Only remove the confirmed damaged file. | Passed in an isolated plugin host. Cancel, stale approval and a replaced file left the fixture intact. A new approval removed only the damaged pack. |
| Profile editing and provider selection | Preserve drafts, previous model and unrelated profiles | Synthetic template creation, draft protection, active selection, removal, restore and refused local server checks passed. |

## Installed Omarchy plugin

The installed daemon matched the remote-ui binary, SHA-256
`cef7f68858fbc0de552c1e8897fd57a21749e6f413869b131bb84e1fb45a11e1`.
The existing shell loaded `ui-a66a39006b866cc7`. A backup preceded installation.
Accessibility presses on the real Russian bar button switched floating to
16:10 and back, then wide to 16:10 and back. Settings opened at 960×680 and
the Interface page exposed the sidebar control. The final mode was floating.

At 1920×1080 and 125% scaling, the desktop measured 1536×864 logical
pixels including the 26-pixel system bar. The sidebar reserved the rightmost
154 logical pixels from x=1382, or 320 in wide mode. This is a reserved work
area on one monitor. Fullscreen applications may ignore it.

A two-colour test marker straddled the measured boundary. A local region
capture of the marker across the boundary included both colours. Ending
the region at the left edge of the sidebar yielded 800 green and zero red
pixels. No desktop frames were saved or sent. Conferencing applications
and full-monitor sharing were not verified. Share one window or select
the area to the left of the sidebar.

## Automated checks

The backend library, archive cycle and window guard passed 1069, 4 and 1
tests. The remote-ui library, host, translation, macOS settings source
guard and settings reset suites passed 105, 249, 3, 11 and 10 tests.
Eight tests were ignored in total. Both Python smoke tests passed. The
schema and Russian catalogue matched their generators. QML lint reported
only dynamic shell QObject properties.

## Slint comparison

Both debug UI builds used the same isolated X11 display settings,
720×600 window, default dark appearance, top of the AI providers tab,
Russian and English, local provider, no active model and a synthetic
123000000-byte rejected pack. Captures used the embedded Slint MCP.

The initial button retained its location at y=411 in both languages.
The new warning and both 32-pixel buttons fit without clipping.
Cancel returned to the review button in both languages. The generated
translation pairs were present and no new symbols were required.
Only the unrelated free-space estimate below the controls varied.
The six comparison and confirmation images are retained locally.
The QA build was separate from the installed plugin.

## Scope and remaining checks

Windows and macOS runtime checks were not performed. The installed
plugin was tested through its bar and settings, without starting a
personal recording or sending screen contents. No global shortcut was
changed. Unverified dispatch includes F1, F3, F4, F6, F7, F8, Shift+F8,
Ctrl+F8, F9, Shift+F9, Shift+Alt+1/2/3, Super+F9 and Super+Shift+F9
(press and release), and Super+F10. No live P100 image request was made.
