# Questions and capture review

Baseline 5f0c5d07. Compare the same 1024 × 768 Windows desktop at 100%,
default theme, English and Russian, synthetic full-screen test label,
empty disposable profile, local stub for image requests. Enter with F8,
drag from (145, 246) to (505, 366), release. Repeat with Esc and F8 to
cancel. No scrolling. Review the outline and the mode control during the
drag. The stub records image presence and shape only.

## Recorded checks

- Capture baseline `5f0c5d077946e8255ac1606324ca571562786e06`, first fix
  `4de6886a72b6facad2d548c634b0c9c6bcf9ece3`. In both locales the baseline
  lost the first drag. With the fix, the outline and size badge enclose
  the test label. The two mode buttons and cancel hint stay legible.
  The local fixture received one JPEG at 360 × 120 and the response card
  opened and closed. Esc, F8, right-click and a tap sent no further images.
  The route selected in Settings persisted after closing the window.
- The same instrumented Windows build received all 13 keyboard actions in
  both languages, including reading a synthetic 12-character selection.
  Check dispatch separately from registration. Audio playback needs a
  separate speech engine and was not assessed by the selection test.
- Profile baseline on that first fix, 720 × 600 Settings, default zoom,
  same locales, empty initial profile list. Open Profile, enter a draft,
  go to the end of Hermes, make a rejected local request and return to
  Profile at the top. The draft disappeared. Save the first notes, create
  a second profile, save again, move it to trash and restore it. Only one
  profile existed after creation. Compare the same states after the fix,
  switching between both profiles and verifying their distinct contents.
- Check the toolbar, automatic answers, diagnostics, capture, archive and
  read-aloud cards for legible labels, enabled actions, correct dismissal,
  status, translation and recovery. The shared Settings layout is unchanged.
  All runs use disposable state and restore the original test directory.
  Screenshots and per-build logs stay outside the repository.
