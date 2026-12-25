# Keep the selected text intact when reading on macOS

Read-aloud must copy selected text without typing into the focused application. Winit needs the modifier transitions as well as the Command flag on the C events. Send one complete Command+C sequence after the physical shortcut is released. If Accessibility is unavailable or an event cannot be created, post nothing. Release the synthetic modifier and all allocated events.

Check the sequence in a native AppKit text view and a Slint input on the same candidate. With a 12-character fixture, both must report 12 copied characters with the original field unchanged. Retain the existing empty-selection and permission-error paths.
