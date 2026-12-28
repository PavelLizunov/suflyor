# Pause a lecture and listen to the selected text

On Omarchy the owner needs a break in the current session. Reuse Pause, including its active-session guard. Leave Stop and the shortcut for reading playback alone. Expose the new keyboard command in Help and Hotkeys. Default to Super+Shift+F2, skip occupied combinations and allow reassignment. Check a second press, holding, conflicts, a stopped timer, both sound inputs and continuity of the archive.

The open definition must remain readable in a small tile. Keep its title and actions visible while the body scrolls. Let a listener read the open definition or an individual answer fragment with the configured voice, never a stale response. Ignore unavailable or incomplete definitions. Keep the player controls and the original full answer when closed.

Verdict: Extend — existing Rust pause callback and tile player, Slint and Omarchy controls. They already own meeting state, read-aloud and cancellation. No new engine or external dependency.

Use the same synthetic shopping-cart example for each version, Russian and English, with a long nested definition and a short one. Capture the overlay and tile in the same default theme, geometry, scale and scroll positions before and after. Inspect the playback request using a silent fixture. Run targeted tests and the relevant native and Wayland hotkeys. No live user recording or playback will be used for testing. No public release.

Before, tree shared by 7611e1af and 1b242b77. With the definition of Stateless open the player requests the answer. The Omarchy tile scrolls its title and close control away. The native long definition does not scroll on Mac. Reproduced in both locales on the baseline with silent test input, including the 460 x 360 Omarchy tile on a 1920 x 1080 display at scale 1.

For the archive, distinguish transcript from summary. Offer an editable session title from the selected Ninitux provider only on explicit request. Leave background naming local. Save only on confirmation. Exercise this on a synthetic lecture and a test endpoint, including cancellation and stale responses.
