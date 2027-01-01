# UI consistency across the desktop applications

## Goal

Keep the existing workflow, settings and feature set. Make visible actions
usable across supported window sizes and languages. Start with the controls
that lose clicks, conceal text or misreport state. Simplify repeated or
irrelevant cues without hiding active errors, confirmations or recovery.

## Verification

- Compare the UI in 0.43.0 to an exact candidate on the three systems.
  Separate live interaction, actual components with synthetic inputs and
  paths found only in source. Track individual observations by screen and
  group repeated instances by cause.
- Cover all 17 settings sections, both languages, narrow and standard
  layouts, navigation, scroll ends, return paths, text selection and playback.
  Keep the overlay's compact mode and its global input paths usable.
- Prefer a stable gutter, intrinsic label sizes, reserved hit areas and
  reflow to cut-off controls. Check spacing and contrast on actual pixels.
  Use the WCAG2ICT guidance as an inspection aid, with explicit exceptions
  for inactive components and the limitations of raster measurements.
- Require the targeted project checks and screen comparisons. Preserve the
  original release, profiles and records. No release or data migration.
