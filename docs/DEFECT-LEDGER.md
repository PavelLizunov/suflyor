# Defect ledger

Every finding of an audit, review or investigation is recorded here before it is fixed or deferred. Line numbers refer to master 8a38baccc38ec317693be4dde376e958e8f3c242 unless an entry says otherwise.

Rules: a severity mark means the defect was confirmed in source; bold P0 or P1 also means it was demonstrated by a failing test or a reproduced run. A suspicion that was not demonstrated is an `UNVERIFIED IMPORTED HYPOTHESIS` and carries no severity mark. An entry is closed by the pull request that fixed it, after that pull request is merged. Refuted claims are not entries.

Severity: P0 data loss, security exposure or total failure; P1 wrong behaviour in common use; P2 rare cases or degraded behaviour; P3 minor.

## Desktop layout and interaction, 2027-01-01

Baseline 69b4b23f, with synthetic records. Component cases deliberately
exercise long content and constrained layouts. Each row represents a
distinct finding, independent of the number of repeated frames.

| ID | Severity | Status | Evidence |
|---|---|---|---|
| D-253 | **P1** | Reproduced | Slint settings put a 14-unit scroll target inside the active row. Windows and Mac clicks at x=179 and x=187 stay on Diagnostics instead of opening Memory. |
| D-254 | P2 | Reproduced | The Russian basic-settings button extends 3 units beyond the Windows rail and is clickable in the adjacent column. |
| D-255 | P2 | Reproduced | Selected answer and transcript text uses black on a dark blue background, approximately 2.1:1, on Windows and macOS. |
| D-256 | P2 | Reproduced | The inactive memory star blends into transcript rows on all three platforms. |
| D-257 | **P1** | Reproduced | Omarchy displays only 9 of 250 pixels of the rate picker below a 900 × 640 transcript. Keyboard selection still works. |
| D-258 | **P1** | Reproduced | The Omarchy speaker-detection Cancel label occupies more than 43 units over a four-unit target. Pointer clicks miss. |
| D-259 | **P1** | Reproduced | A click on a protruding archive action label can trigger a different action in the Omarchy component. |
| D-260 | P2 | Reproduced | A narrow Omarchy queue has a live transcript caption wider than its active target. |
| D-261 | P2 | Reproduced | Omarchy displays a successful wizard summary even when both audio tests are unchecked. |
| D-262 | P2 | Reproduced | The meeting title and overwrite warning in Omarchy archive confirmations are very dim. |
| D-263 | P2 | Reproduced | Omarchy wizard result labels have a 1.78:1 contrast ratio against the tested palette. |
| D-264 | P3 | Reproduced | The active Omarchy server row still offers to select the same model. |
| D-265 | P3 | Reproduced | The active Omarchy settings item has a weak state marker. Group headings use low-contrast text. |
| D-266 | P2 | Reproduced | Guided input labels disappear on entry and the profile example uses muted placeholder text. |
| D-267 | P2 | Reproduced | Omarchy uses low-contrast text for the active question profile, empty queue guidance, pause state and answer errors. |
| D-268 | P2 | Reproduced | A short Omarchy settings menu can open a page with the selected item outside the viewport. |
| D-269 | P2 | Reproduced | The plugin loses the chosen language when the daemon exits. Reopening it restores the language. |
| D-270 | P3 | Reproduced | Empty Slint transcript checkboxes are hard to distinguish from the row background. |
| D-271 | P3 | Reproduced | A short Slint answer leaves excess space between the terms heading and its list. |
| D-272 | P2 | Reproduced | Slint transcript footer captions disappear at narrow widths in selection mode. |
| D-273 | P2 | Reproduced | The player can consume the answer area at the minimum Slint tile height. |
| D-274 | P2 | Reproduced | The restore control overlaps the profile trash chooser on a narrow Slint page. |
| D-275 | P2 | Reproduced | Narrow Slint diagnostics omit details and allow copy feedback to crowd adjacent action labels. |
| D-276 | P2 | Reproduced | Profile save and AI actions overlap at narrow Slint widths. |
| D-277 | P2 | Reproduced | At 480 × 320 Windows clips 46 units from voice and interface selectors, including the dropdown arrows. |
| D-278 | P2 | Reproduced | The secondary update action is clipped on a constrained Slint page with an available update. |
| D-279 | P2 | Reproduced | In the Russian Slint bar a disabled AI status crowds the archive action. Queue and sound states also reproduce D-248 near the paging threshold. |
| D-280 | P2 | Reproduced | The Russian live transcript tab is cut off on a Slint queue with wider font metrics. |
| D-281 | P2 | Reproduced | The personal memory input pushes part of Add outside the card at Windows minimum width. |
| D-282 | P2 | Reproduced | The Slint review row cuts off Reject and Delete at wider font metrics. The screenshot enable action also overflows a card. |
| D-283 | P2 | Reproduced | A short Omarchy reply tile hides the follow-up field when the memory prompt is visible. |
| D-284 | P2 | Reproduced | The Omarchy profile trash row clips its last action at constrained widths. |
| D-285 | P3 | Reproduced | In 790 desktop pointer trials, microphone, system audio, question, capture and the selected profile tab stay pixel-identical under the pointer in both languages and all ten conditions on Windows and macOS (100 occurrences). |
| D-286 | P2 | Reproduced | With the OCR executable present but no Russian language data, both Omarchy OCR commands fail on the Russian test image. |
| D-287 | **P1** | Reproduced | Clicking the selected Description segment changes the screenshot request to Translation. The two labels share a single toggle. |
| D-288 | P2 | Source verified | The OCR picker offers description and translation even though its host ignores both choices. Practice can revert to a misleading Description label after toggling. |
| D-289 | P2 | Reproduced | At minimum width the components list cuts off Open or Install next to the package name and hint. |
| D-290 | P2 | Reproduced | The recording limit editor can disappear past the audio card. Disk caps and the microphone test also exceed available space. |
| D-291 | P2 | Reproduced | The server backup commands run past the right edge on the Updates page. |
| D-292 | P2 | Reproduced | A long screenshot test result is cut off next to the action in the provider card. |
| D-293 | P2 | Reproduced | At 480 units the model storage buttons, engine actions and bearer-token command exceed the card width. |
| D-294 | P2 | Reproduced | The text and vision model installers offer unavailable actions beside the only usable one and crop the final action. |
| D-295 | P2 | Reproduced | The model source buttons use two different column dividers. Translated labels can be truncated. |
| D-296 | P2 | Reproduced | Profile template and Hermes actions leave too little room for their input or extend past the row. |
| D-297 | P2 | Reproduced | The diagnostics board applies singular masculine Russian adjectives to plural and feminine labels. |
| D-298 | P2 | Reproduced | The screenshot account commands compete for space with their selectors. A long provider test or API key action also exceeds the narrow card. |
| D-299 | P2 | Source verified | Copy selected remains available with zero checked rows. Both copy buttons acknowledge a single copy operation in Slint and Omarchy. |
| D-300 | P3 | Reproduced | A fresh transcript search shows position 0 of N and enables both navigation buttons even without matches. |
| D-301 | P3 | Source verified | The Omarchy checkbox to select a line is described as immediately copying the selected text. |
| D-302 | P2 | Source verified | Slint cuts off wrapped utterances at 120 units. The clipped continuation has no separate scroll target. |
| D-303 | P3 | Reproduced | The speaker count slot is too narrow for Auto. The re-detection dialog allows too little room for its Russian action. |
| D-304 | P2 | Source verified | The Slint re-detection toolbar may take the entire transcript viewport when speaker names, progress and an approximate timing warning appear together. |
| D-305 | P3 | Source verified | Before token or model status is received, the Russian UI shows hard-coded English placeholders. |
| D-306 | P2 | Reproduced | In the narrow AI panel, cloud bridge save actions and refresh captions can extend beyond the right edge. |
| D-307 | P2 | Reproduced | In a short Slint answer the definition and memory editor push the follow-up field below the bottom edge. |
| D-308 | P2 | Reproduced | Slint and Omarchy both offer two stop buttons for the same narration. A paused voice still has a reading label. |
| D-309 | P2 | Reproduced | The active Slint player has an extra 44-unit blank tail in the answer after the last block. |
| D-310 | P2 | Reproduced | With the capture warning and model on a narrow tile the Slint drag handle covers the number and both labels are cut off. |
| D-311 | P2 | Reproduced | Slint memory stars, term chips and code copy buttons are shorter than the adjacent 24-unit narration button. Inactive stars are hard to see. |
| D-312 | P3 | Source verified | The tile send action looks active with an empty follow-up. Unnamed code and follow-up controls also lack accessible actions. |
| D-313 | P3 | Source verified | Terms are packed for a 400-unit width and fixed chip widths cannot shrink in a narrower definition. |
| D-314 | P2 | Reproduced | Groq, Whisper and GigaAM buttons overflow their speech-recognition card at minimum Slint width. The optional key and folder requirements are lost in clipped placeholders on both desktop front ends. |
| D-315 | P2 | Source verified | A failed Groq configuration write retained the unsaved key in memory while the field was cleared and the previous status remained visible. |
| D-316 | P2 | Reproduced | In a short tile with a pending excerpt, timer and active narration, the editor collapses to a sliver of text and the countdown falls outside the window. |
| D-317 | P2 | Reproduced | At the transcript minimum height the speaker name fields are only partly visible even with two short names and spare space for rows. |
| D-318 | P3 | Source verified | The queue disables sending to an occupied answer tile without explaining why the target is unavailable. |
| D-319 | P3 | Reproduced | A full Save label repeats in an adjacent tooltip over the edited memory fact in the Omarchy settings. |
| D-320 | P2 | Reproduced | In floating mode the interface help still says that a sidebar reserves space on the monitor. |
| D-321 | P2 | Reproduced | In the narrow Omarchy audio card, the count and truncated retention selector do not identify the unit together. |
| D-322 | P3 | Source verified | The Omarchy dropdown's accessible label can name only the current value while the actual control is nested inside a named container. |
| D-323 | P2 | Source verified | Several Omarchy field rows shrink a text editor or selector to zero width before allowing a compact action to wrap. |
| D-324 | P3 | Source verified | Settings placeholders in Omarchy default to a dim or darkened color regardless of the actual background. |
| D-325 | P2 | Source verified | The Omarchy settings heading gives the translated Close and Setup wizard buttons no minimum space when the window is constrained. |
| D-326 | P3 | Reproduced | Two Omarchy buttons for Ninitux open the same wizard on the subscription card, with different server-busy checks. |
| D-327 | P2 | Reproduced | The Components hub refers to Fine tuning to install the local engine. The download is offered on AI models → Download models. |
| D-328 | P2 | Reproduced | The question detector refers to a nonexistent Local AI tab when the model is installed but its runtime is missing. |
| D-329 | P2 | Reproduced | Both screenshot provider forms can report Not downloaded while Strata is downloading or activating. Omarchy also offers two unusable actions beside Cancel. |
| D-330 | P3 | Reproduced | Omarchy hides important detector restart guidance and inactive explanations in low-contrast text. |
| D-331 | P3 | Source verified | The subscription actions in the Slint cloud form remain clickable while a model is changing or a server request is outstanding. |
| D-332 | P3 | Source verified | Components points to a nonexistent Choose a model label for local model installation. The actual controls are On this PC and Download models. |
| D-333 | P2 | Reproduced | In a short Slint subscription card a long answer model makes the entire viewport scroll horizontally. Even Check again and the link entry no longer fit. |
| D-334 | P2 | Reproduced | The second and third Slint wizard pages cut off the end of one of their two actions at a narrow width. |
| D-335 | P2 | Reproduced | Omarchy clips Set up this computer and Skip on a 532-unit wizard. The captions share a row with decorative icons. |
| D-336 | P2 | Reproduced | In the Omarchy wizard the capture guidance assumes invisible windows even though the supported compositor can mask them with black rectangles. |
| D-337 | P2 | Source verified | The Slint summary reserves 240 units plus spacing for labels and statuses. Only a few words can fit in the detail column and the card clips its bottom without a scroll area. |
| D-338 | P3 | Source verified | The Omarchy wizard keeps the previous scroll offset when switching between manual and guided forms on the same step. A short rail can hide the current step. |
| D-339 | P3 | Source verified | The Slint verification question accepts Return even when the Send action is disabled on an empty value. |
| D-340 | P3 | Source verified | The Omarchy wizard stores manual mode only in its local view. Returning to the setup after saving a step can show the automatic page instead. |
| D-341 | P2 | Source verified | On Omarchy, the setup assistant offers both model names and subscription links as optional input with no label while typing. The alternate form still uses an obsolete, untranslated subscription name. |
| D-342 | P2 | Source verified | The native Linux wizard promises invisible windows in captures while its own settings page describes compositor masking instead. |
| D-343 | P3 | Source verified | A first-run setup page can issue the same check twice while a previous check is running. The wizard also leaves a dash where an unchecked result needs a label. |
| D-344 | P2 | Source verified | Mode cards on the native wizard are pointer-only. Assistive tools have no way to activate a choice. |
| D-345 | P3 | Source verified | On the native guided setup form, link and search labels disappear once users type. The subscription link is also labeled only by a placeholder. |
| D-346 | P2 | Reproduced | The archive can show five selected sessions followed by a request to change only three. Neither the session count nor the completion notice explains ineligible audio. |
| D-347 | P2 | Source verified | The native audio confirmation always says Confirm. Omarchy takes its action label from the last local click, which may not match the operation prepared by the daemon. |
| D-348 | P2 | Source verified | A second prepare request can replace the pending batch while its confirmation is still on the way to the remote view. |
| D-349 | P3 | Reproduced | The archive promises Enter to open a session when empty or unable to load records. An unavailable catalog still offers search and bulk actions. |
| D-350 | P3 | Reproduced | The palette offers to open a tile with Enter even with no matches. Result type labels, guidance and recent history headings are very dim. |
| D-351 | P3 | Reproduced | After an interruption the recovery preview shows the internal audio source markers sys and mic in both languages. |
| D-352 | P3 | Reproduced | An empty question and answer reserve space above the last lines in the short recovery preview. A long preview can also widen the scroll area. |
| D-353 | P3 | Source verified | The native archive can trigger Enter on a stale row behind a rename or delete confirmation. The palette also accepts indices beyond the visible result list. |
| D-354 | P3 | Source verified | The archive offers to clear an empty selection and still enables Select latest with no valid count. |
| D-355 | P2 | Reproduced | In a 480 px archive, the session title collapses to a single ellipsis and the last action crosses the row border. This also happens with only one session. |
| D-356 | P2 | Reproduced | The native rename field competes with summary and coaching controls. They can open another view while an uncommitted title is being edited. |
| D-357 | P2 | Reproduced | Empty space between archive actions opens the session. A near miss on the toolbar has an unrelated effect. |
| D-358 | P3 | Reproduced | Storage row text follows the old search index instead of the selected sessions. The text markers look like part of the title. |
| D-359 | P2 | Source verified | Archive actions and destructive confirmation buttons lack keyboard activation or an accessible action. Long session names can also displace confirmation controls. |
| D-360 | P3 | Source verified | The native archive uses a white caption on a translucent red delete button. Active and hovered states can both lose contrast. |
| D-361 | P3 | Source verified | The palette can retain a previous scroll offset after a new search and recent chips compete with the Enter hint. |
| D-362 | P3 | Source verified | The archive can show a cloud summary warning while managing audio, without any summary action in that view. |
| D-363 | P2 | Source verified | Rows excluded from storage management (including a live recording) still look selectable and ignore input without an explanation. |
| D-364 | P3 | Source verified | A successful archive or restore uses the same warning color as an error. |
| D-365 | P2 | Reproduced | While asking to restart, the bar still offers Quit. The other direction also leaves a competing action visible. Both Slint and the Omarchy panel have this issue. |
| D-366 | P3 | Reproduced | The restart and exit prompts sit below the vertical center of their buttons in the native bar. |
| D-367 | P3 | Reproduced | The Windows tray says Resume but shows the Pause icon. Disabled rows are not marked as disabled for assistive tools. |
| D-368 | P3 | Reproduced | The macOS status item uses English menu commands and a fixed English tooltip after the app starts in Russian. |
| D-369 | P3 | Source verified | The standalone Wayland status menu always offers Pause, including on pause and before a session. The Omarchy plugin has its own bar. |
| D-370 | P3 | Source verified | Windows tray commands have no arrow navigation or keyboard activation. Escape is the only menu shortcut. |
| D-371 | P2 | Reproduced | Omarchy shows only the microphone idle status when recording a question from system audio. The live state is only identifiable by a small dot and a source icon. |
| D-372 | P3 | Source verified | Locked voice buttons retain their original label and a generic accessible name, even when the next click stops recording and sends audio. |
| D-373 | P2 | Reproduced | On the vertical Omarchy bar active and paused sessions have the same silhouette and color. The horizontal text is hidden in that orientation. |
| D-374 | P3 | Reproduced | The send button in the Omarchy question dialog is shorter than its input and does not line up with the field bottom. |
| D-375 | P3 | Reproduced | The Omarchy code language, Copy action and Terms header inherit a dim shell color. When visible these are useful information and actions. |
| D-376 | P2 | Reproduced | The voice and memory icons beside paragraphs are hard to distinguish from the background. The unmarked star is faded twice and has no visible keyboard focus. |
| D-377 | P2 | Reproduced | The Omarchy tile capture warning competes with the full source badge and the actions. At 405 px only an ellipsis is left in place of the answer number. |
| D-378 | P2 | Source verified | An active voice can lose its Stop button in the header when the voice becomes unavailable. A duplicate stop action takes up space in the player. |
| D-379 | P3 | Reproduced | The auto-close countdown, paused status and configuration hints can disappear against the default dark background. |
| D-380 | P2 | Source verified | The Omarchy follow-up arrow looks available with an empty draft, and whitespace can reach the submit callback. Its tooltip names the input instead of the action. |
| D-381 | P3 | Reproduced | The reading strip and help table use the low-contrast desktop hint color for headings, source names and copy actions. |
| D-382 | P3 | Source verified | The answer reserves 44 units of bottom padding when narration starts even though the player has its own layout row. |
| D-383 | P2 | Source verified | The short Omarchy tile tries to stack the full question, source, answer, memory editor, narration, follow-up and countdown. Secondary content can displace the requested answer. |
| D-384 | P3 | Source verified | Omarchy still offers actions in other session rows while a name is being edited, including deletion and summary generation. |
| D-385 | P3 | Source verified | System-audio recording and a paused session lack explicit status labels in the vertical bar tooltip. It uses the stop action as if it were the current status. |
| D-386 | P2 | Source verified | The typed follow-up is cleared on dispatch even if the host rejects that turn. A lost connection, a busy conversation or a blank request can discard the draft. |
| D-387 | P3 | Source verified | The text question and follow-up inputs in Slint rely on disappearing placeholder text for their names. The Omarchy memory editor has no accessible name. |
| D-388 | P3 | Source verified | A long question on an Omarchy tile is cut off after two or five lines with no way to scroll the prompt. |
| D-389 | P3 | Source verified | The copy action in a code block is indistinguishable by name from the full-answer copy action on Omarchy. |
| D-390 | P2 | Source verified | With the Omarchy bar at the bottom or right of the screen the dismissal layer forwards screen coordinates to a bar-local hit test. A second click can miss the intended target. |
| D-391 | P2 | Source verified | A forwarded click through the dismissal surface can reach items disabled or clipped by their parents. Extra mouse buttons are forwarded as well. |
| D-392 | P2 | Source verified | The Components tab marks system Tesseract ready when its language files are absent. When the executable is missing the Linux row promises a Windows-only installation action. |
| D-393 | P3 | Reproduced | The same drag for description, translation and reading has identical outlines on Omarchy. The system selector also gives no size feedback while the user adjusts the rectangle. |
| D-394 | P3 | Source verified | Omarchy help directs readers to install OCR through an unavailable Components action. The two shortcuts for reading a region appear unrelated. |
| D-395 | P3 | Reproduced | Russian readiness statuses use the same masculine adjective after recognition, plural hotkeys and stealth. The same issue occurs in the manual wizard. |
| D-396 | P3 | Reproduced | During untested diagnostics a dash occupies the middle third of each Omarchy row. The device name, long shortcut list and screen-sharing warning share the remaining narrow columns. |
| D-397 | P3 | Component fixture | Readiness and wizard rows print the check or result again when the detail equals the heading, readiness label or generic success. |
| D-398 | P3 | Component fixture | The wizard summary on a short setup card reserves a separate detail line for a placeholder dash. |
| D-399 | P2 | Source verified | The plain answer selection collapses all line breaks and indentation inside code and destroys table spacing. A length cap alone also fails to bound thousands of short paragraphs. |
| D-400 | P3 | Source verified | Long answer selection can silently end at the byte limit. The only hint is an ellipsis added to the selected text and therefore copied into a command. |
| D-401 | P2 | Source verified | Slint code lines and tables are clipped on the right, with no horizontal scrolling in the block. Maximizing cannot reveal a line wider than the screen. |
| D-402 | P2 | Source verified | The Omarchy code area and table also have no horizontal navigation. The default UI font can be proportional even when columns depend on aligned spaces. |
| D-403 | P3 | Source verified | Fences without a language produce an empty code heading next to a row of icons. |
| D-404 | P2 | Reproduced | The default code font is a Windows Terminal font. On macOS, equally padded cells in an answer table start at different x positions. The fallback is proportional. |
| D-405 | P2 | Source verified | The native Linux setup window receives only the macOS flag. The screen-sharing step falls back to Windows guidance and omits the Hyprland mask warning. |
| D-406 | P2 | Source verified | Archive delete and summary dialogs give focus to a Cancel control outside the Escape handler. Tab can move to the underlying session. |
| D-407 | P2 | Source verified | Speaker re-detection can leave keyboard focus behind the confirmation, including the editable speaker names. Escape does not reach a sibling focus scope. |
| D-408 | P2 | Source verified | A Groq connection test may show success for the saved key while a different, unsaved value is in the editor. |
| D-409 | P2 | Source verified | In a short answer a marked paragraph keeps the editor open while a term can start loading without a visible definition or Back. Read-aloud may switch to the hidden term. |
| D-410 | P2 | Source verified | On a bottom or right Omarchy bar the separate protected mark uses window-local coordinates as absolute screen offsets. Its visible pixels no longer follow the button. |
| D-411 | P3 | Source verified | An inapplicable archive operation leaves a count referring to the old selection after the user deselects or checks other sessions. |
| D-412 | P2 | Source verified | Without an OCR executable, reading the screen can silently pass a region to a configured image model. The selection UI does not distinguish it from local OCR. |
| D-413 | P2 | Reproduced | A paged toolbar leaves the last 39 units of the Russian microphone action at width 1050 or an 8-unit lock fragment at width 640. The clipped part remains clickable. |
| D-414 | P3 | Reproduced | Previous and next controls in the paged bar sit 3 logical units lower than the actions in the same row. |
| D-415 | P2 | Source verified | The setup summary and step indicator mark screen capture protection as complete without checking that the requested rule was applied. |
| D-416 | P3 | Source verified | A panel uses the shell default thickness on screens with a larger cutout. The plugin API does not expose barSizeFor. |
| D-417 | P2 | Source verified | Enter on a new Omarchy transcript search can arrive before the first result count and silently do nothing. |
| D-418 | P2 | Source verified | Omarchy archive management and selection actions use pointer-only shell buttons. Keyboard navigation skips them. |
| D-419 | P2 | Source verified | If opening the transcript player fails, a new player can start with the default rate and volume while the controls still display the edited values. |
| D-420 | P2 | Source verified | The Omarchy player names the seek and volume controls but the shell sliders do not implement keyboard adjustment. |
| D-421 | P3 | Source verified | The settings picker lacks the shell’s j and k traversal on an open list. Several detached selectors only announce the current option. |
| D-422 | P2 | Source verified | Recording or transcription failures in follow-up questions use a short source badge. The distinguishing part of a long error is elided. |
| D-423 | P2 | Source verified | The Omarchy player writes an unconfirmed seek position on release. The thumb can report a jump even if the recording failed to open. |
| D-424 | P2 | Source verified | The native transcript position is exposed to assistive technology but does not receive keyboard focus or handle arrows, Home or End. |
| D-425 | P2 | Source verified | The native voice follow-up latches its stop button before the microphone accepts a request. A failed accessible activation leaves the wrong state and symbol. |
| D-426 | P2 | Source verified | Cancelling the pointer grab during an unlocked follow-up leaves capture running in Slint. Omarchy submits the interrupted recording on cancellation, including keyboard focus loss. |
| D-427 | P2 | Source verified | Several native answer actions support pointer and accessibility invocation but do not participate in keyboard traversal. This includes read-aloud controls, code copy, stars, terms, voice follow-up and the overflow menu. |
| D-428 | P3 | Source verified | The shared close control has no focus indicator and cannot be reached with Tab. |
| D-429 | P2 | Source verified | An interrupted or declined transcribed follow-up can leave the recording status on the answer after capture ends. |
| D-430 | P3 | Source verified | Unavailable answer regeneration and cloud actions appear enabled while the model is busy. Pressing either closes the menu with no result. |
| D-431 | P2 | Reproduced | The voice test status paints instructions, pending work and successful verification in the same danger color as a failure. The status has no structured outcome in either frontend. |
| D-432 | P2 | Reproduced on intermediate build | The native notice scroll view asks for 50 logical units in a 26-unit row. The compact memory editor and read-aloud controls can clip the send row by two units. Check an audio error, memory editor, countdown and active transport together at height 200. |
| D-433 | P2 | Reproduced on intermediate build | The answer switches back to the expanded layout at 420 units with no allowance for simultaneous panels. The last 17 units of the input are lost at height 460 with playback, a definition, memory editor and an audio warning. |
| D-434 | P2 | Source verified | Omarchy restarts the close timer on selection changes but allows the answer to disappear while the selected text is still in use. |
| D-435 | P3 | Source verified | The shell applies a second darkening step to section headers, including the Terms label with an already attenuated color. The active theme can lose contrast against dark popups. |
| D-436 | P2 | Reproduced on intermediate build | A short answer with a selection, an audio notice and playback leaves only 11 units for reading. At the smallest size, opening a definition can displace the remaining text. |
| D-437 | P2 | Source verified | The seventeen advanced settings tabs expose pointer and accessibility actions but no keyboard traversal. In a short window keyboard users cannot bring the last tab into view. |
| D-438 | P1 | Reproduced on intermediate build | Adding focus traversal above the tab touch area lets a press move keyboard focus without opening the clicked section. The selected tab remains Profile when clicking Coaching or Memory on macOS. |

## Omarchy shell compatibility, 2027-01-01

Follow-up on the desktop candidate. These observations are separate from
the 186 entries in the original comparison.

| ID | Severity | Status | Evidence |
|---|---|---|---|
| D-439 | **P1** | Reproduced on intermediate build | Four clicks on the bar icon after pausing and ending a session leave the panel open. The original Quattro shell lacks the containment helper called by the dismissal layer. |
| D-440 | P2 | Reproduced on intermediate build | Choosing Set up from Components destroys the page during the local tab change. The visible tab switches, but six jumps fail to send the selection callback to the host. |
| D-441 | P2 | Reproduced on intermediate build | On a shell without the locale singleton the service and panel read the language and layout direction from an undefined object before the host reports its language. |
| D-442 | P3 | Reproduced on intermediate build | The bar and two setup controls call a missing animation duration function on the original Quattro shell. |
| D-443 | P2 | Reproduced on intermediate build | The scrollable wizard card repeatedly schedules its column layout from inside a layout pass. The two-language navigation test logged 300 such warnings on 9e962c49. |
| D-444 | **P1** | Reproduced on unpublished build | On 4f4380a7 the guided setup card appears empty and does not respond to clicks in either language, although its actions still have coordinates in the item tree. Check the rendered card and navigate it in both directions. |

## Settings and model discovery, 2026-12-31

### D-251 Unchecked Strata models appear unavailable   Severity: P1   Status: Candidate

On 1d79dec1 the offline catalogue has no machine fit information. Settings
counts all 40 variants as unavailable. A selected older Terminal also masks
a prepared current catalogue until the active installation changes.

### D-252 Saved subscriptions still look like first use   Severity: P2   Status: Candidate

The verified subscription view still invites users to enter a link. Omarchy
also shows an unrelated seven-step navigation rail. The macOS selector
shows the bridge when Ninitux AI is active.

## Linux voice startup, 2026-12-29

### D-250 First hold reaches managed llama during its cold start   Severity: **P1**   Status: Candidate

On Linux 49e2028d using the managed 12B QAT model, GigaAM correctly
transcribed the first arithmetic question at 3.303 s. The answer tile
reported an HTTP 503 at 3.305 s. The configured model became healthy
at 15.147 s, but the question never received an answer. The tile
remained in the failed state until exit. Keep speech capture and
transcription usable while the app starts the local model. A cancelled
request or a changed route must not be sent later.

The candidate in #420 keeps capture and recognition available during
startup. Two cold requests with a managed model received correct answers.
Closing the tile or changing the selected route produced no submission.

### D-249 Both Linux hold controls indicate recording before the device opens   Severity: **P1**   Status: Candidate

On d01f3e51 the microphone press marks the input as recording before
the device has opened. A 3 ms lead-in lost the first 12 ms of speech.
The remaining 1,718.5 ms matched the input byte for byte. On 49e2028d
all six microphone and six system holds lost the start of the reference
utterance when playback began on the indicator. The missing intervals
ranged from 8.25 to 15.75 ms and from 4.5 to 12 ms respectively.
An unavailable microphone produced one positive recording signal.
Four quick releases on each working microphone produced eight more,
without any speech request. The next normal hold succeeded on both.

The first two-input repair still lit the system recording indicator
in an active meeting with a working microphone and an absent pinned
output. Attaching a collector does not prove it has received system
audio. Check for samples from the same meeting and repeat with a
working output. A microphone chunk must never satisfy this check.

The candidate in #420 waits for the first samples from the selected
source. A completed hold or a different meeting cannot acknowledge it.

### D-248 Native Russian Linux bar clips the right edge of Quit after an answer   Severity: P3   Status: Reproduced

On d01f3e51 with the native Slint X11 QA build at scale 1, the 1280 × 64
bar places the 30-pixel Quit control at x=1259 after one tile opens. The
last nine pixels fall outside the window. Its centre remains visible.
Idle, recording and English controls fit. This was present before the
microphone timing work. The Omarchy plugin uses a different bar.
The same Russian overflow and unaffected English layout were reproduced on 49e2028d.

## Entries

### D-247 A separate spoken correction leaves the previous answer active   Severity: P2   Status: Candidate

On f08d51d7 an isolated test of the actual correction predicate returned
false for the Russian equivalent of "Actually, seven minutes away." when received as a new transcript
line. Revoke the pending system answer on that explicit cue with a
replacement. A request for precision and quoted examples must survive.
This concerns cancellation only. Reconstructing a complete question from
two separate lines is outside this check.

### D-246 Live preparation depends on a model filename   Severity: P2   Status: Candidate

On 5ee960b2 two checks require the exact 12B file and one requires one
specific server type. Even another model loaded by the same process loses
the early start. Base private work on a verified local launch, a compatible
request and available capacity. The final model, settings and complete
request must still match. Never opt an attached service or proxy into
receiving tentative speech.

### D-245 A language change can hide the last spoken question   Severity: P2   Status: Open

In a Russian question about Italy followed after 200 ms by an English
question about Spain, the recorded signal contained both parts. On
5ee960b2 a direct decode of the entire recording without overlap lost Spain
on both GigaAM versions at all 20 alignments. The v4 recognizer got Spain
in isolation each time. Keep this case in the live comparison. Matching
two transcripts cannot detect a word omitted by both recognitions.

### D-244 A clipped stop word leaves a replaced question active   Severity: P2   Status: Candidate

The same Russian recording of “Stop, another question. What is the capital
of Italy?” preserved “stop” on 8220efdd but lost its first sound on 5547ec63.
With the initial model calculation delayed 6.6 s, both questions had been
transcribed when the old “300 seconds” reached the screen on 5547ec63.
Recognize the clipped word only in an initial replacement command followed
by the new question. Check several capture alignments, ordinary follow-ups,
quoted phrases and questions about a ranking. The delayed request and any
queued frame must expire together, while the replacement remains valid.
The first fix (99eaba16) missed three of 21 acoustic alignments of that same
utterance. GigaAM doubled a consonant twice and a vowel once. Both control
utterances were identical across all 21 alignments.
At half-millisecond spacing the same recording also produced the variants
“sop” and “ttoop”. Restrict the observed spellings to the full command and an explicit
question. A general edit-distance check could also accept the Russian words for a hundred or a table.

### D-243 A delayed local answer surfaces after a spoken retraction   Severity: P2   Status: Candidate

On 8220efdd the first calculation was held for 6.6 s. After a 1.2 s pause
the speaker explicitly stopped the question and asked for Italy's capital.
Both transcripts had been accepted when the old “300 seconds” reached the
screen, followed by Rome. A correction can also overtake the task before
admission or its queued window after inference. Check all three handoffs,
plus a control where the next question is independent and both answers matter.

### D-242 A second question can hide the first answer before it is readable   Severity: P2   Status: Candidate

On d3272e11 a corrected question followed by another question after 1.15 s
produced the right two journal entries on CPU. The second waiting window
covered the first during generation, before the number and unit appeared in a
composed frame. The same immediate placeholder on d01f3e51 briefly opens for
a retracted question even when the model eventually declines to answer.
Check both the frontmost window and the journal with a delayed local server.

### D-241 An unfinished condition triggers a premature answer   Severity: P2   Status: Candidate

On d01f3e51 a 3.2 s pause after “if it” split the question about keeping an
application in memory. An auto tile appeared 3.75 s before the final sound.
On the same recording d3272e11 retained the second half including the
negation. Check shorter pauses with an audible background and a genuine new
question after a complete sentence as separate controls.

### D-240 Several seconds of silence cause the next short question to be lost   Severity: P2   Status: Candidate

After a session restart on d01f3e51, the speech gate rejected 6.2 seconds
including the question about Germany's capital as noise. No transcript or
answer followed. On d3272e11, keeping only the last 800 ms of leading digital
silence before voice produced one correct answer. Keep the click filter,
actual recording and original speech timestamps intact.

### D-239 Native test cannot resolve Get-FileHash   Severity: P2   Status: Candidate

On 5ab5b82c the Windows backend job failed before Cargo. The DirectML
replacement test launched Windows PowerShell from a PowerShell 7 job and
could not resolve Get-FileHash. Use the Windows PowerShell system modules
in the disposable test process. Keep the real staging script and its
SHA-256 comparison under test.

### D-238 Archive controls can outlive the row under the pointer   Severity: P2   Status: Candidate

In 29c03b6a the Omarchy list uses the result count as its model. A change
of session at the same index can redirect a pending click. Recreate the
delegates when session identities change. Keep a rename or selection on
the same session through ordinary scrolling.

### D-237 Archive search and scrollbar layout   Severity: P2   Status: Candidate

In 29c03b6a a new search can leave the first selected result above the
viewport. A long miss can exceed the available width. The native list
also centres rows inside the intended scrollbar gutter. Reset the scroll
position on a new query, elide long misses and anchor the rows at the left.

### D-236 Shared model and player lifetimes   Severity: P2   Status: Candidate

In 4c99ed3e a queued recognition request can retain a retired model after
a session ends. Closing an unrelated recording can also stop the current
player's progress timer. Invalidate stale generations and tie the timer
to the recording currently playing.

### D-235 Hour-long lectures lose seconds on the Omarchy play button   Severity: P2   Status: Candidate

On 53906ad6 a recorded transcript line at 5,025 seconds shows `1:23…`.
The 76-pixel column includes the play icon and its padding. Reserve space
for hours while keeping the speaker and text columns aligned across rows.

### D-234 Transcript controls crowd out the lecture on Omarchy   Severity: P2   Status: Candidate

On 4255d950 a session with one recorded speaker shows a model picker and
download controls before search. The playback label is clipped in Russian,
long transcript rows are capped at 120 pixels, and even an empty session
offers transcript and title actions. Keep speaker tools available on demand.

### D-233 Help advertises inactive shortcuts   Severity: P2   Status: Candidate

At 5569adc8 the editor shows a conflict, but Help still displays the same
combination twice when an existing binding occupies the new pause shortcut.

### D-232 A delayed archive click can refer to a different row   Severity: P1   Status: Candidate

At 5569adc8 a remote click contains only an index. A search can replace
the results before the title request arrives. Validate the displayed
session id and provider before requesting a title and the id and text
before saving it. Missing or stale click data must have no effect.

### D-231 Archive cannot suggest a title with Ninitux selected   Severity: **P1**   Status: Candidate

At `7611e1af` the manual title action rejects the configured Ninitux route
before issuing any request. The existing local action writes its response
directly into the archive. On Omarchy the prominent Generate action creates
a summary, and the small speech bubble opens the existing transcript.

### D-230 Scrolling a definition hides its title and close button   Severity: P2   Status: Candidate

At `7611e1af` the Omarchy panel scrolls the whole definition card. In a
460 × 360 tile scrolling down to the related terms moves the heading and
close action out of reach. Long definitions in the native tile are elided.

### D-229 Reading an open definition plays the main answer   Severity: **P1**   Status: Candidate

With Stateless open at `7611e1af`, the speech input was the shopping-cart
answer in both languages on the Wayland plugin and the native tile. The
read action only inspected the conversation, never the visible definition.

### D-228 Advanced model settings can open an empty section on Windows   Severity: P2   Status: Candidate

At `4efd18ae` with cloud answers selected, opening the advanced controls on
the PC page changed the switch without showing model storage or engines.
The surrounding card was conditional on the active provider. With a long
catalogue the list could also push those controls below all the results.

### D-227 An old Strata profile makes a placeholder look installed   Severity: P2   Status: Candidate

On Windows at `ff95d6b1` a Strata profile appeared in an empty library. Its
`--native` file was a 39-byte placeholder without a GGUF header. The settings
scan checked only that the path existed. Picking a folder could also select
the first run configuration before checking the model it referenced.

### D-226 Model browsing can change the active route or hide ongoing work   Severity: P2   Status: Candidate

During the D-225 review at `4cad3ba1`, editing Codex options in the Linux
client saved them immediately. A built-in installation could also replace an
external server because both use the local provider. Leaving advanced settings
hid the controls for stopping a speed test or engine update. Incompatible
connection templates could appear as downloads.

### D-225 The local answer model picker lists unrelated files and server aliases   Severity: **P1**   Status: Candidate

In 0.42.0 on Omarchy, the installed-only list included two voices, a diarizer,
a question detector, multiple IDs per service and unconfirmed login prompts.
At `ff95d6b1` the shared inventory accepts these GGUF files and the Windows
and Omarchy catalogue marks server entries installed. The Omarchy page
also opens the complete download list and all engine settings together.

### D-224 The Windows gate can abort on an unknown base   Severity: P2   Status: Candidate

Audit 395, Windows PowerShell 5.1. An unresolved revision wrote a fatal diagnostic before the gate could select its fallback. A separate offline setup fixture described a busy port with the wrong object type. Both failures reproduced on `07eedaa6`. The 11 native gate cases, including an unknown base and an untracked file, and both PowerShell fixture suites passed on `511636dc`.

### D-223 A screenshot instruction appears as a question in the answer card   Severity: **P1**   Status: Candidate

Audit 395, 21.28. A region capture exposed the automatic instruction as a user message. The Windows comparison on `07eedaa6` covers the original image, regeneration and an identical sentence typed by the user. Only the typed sentence appears in the copy, once. The first answer is replaced and the same image is sent once per request.

### D-222 Stop can leave a queued reply or held input bound to the next meeting   Severity: P1   Status: Candidate

Audit 395, 21.02 and 21.13–15. Bind held audio at key down and release both input devices on Stop. Invalidate queued manual and automatic answers before the next meeting. The regression cases in `tile_ptt.rs` and `tile_controller.rs` cover a completed hold, a delayed UI callback and an automatic answer whose format changed while it was queued.

### D-221 CI condition tests can miss changes to the final job   Severity: **P1**   Status: Candidate

Audit 395, 35.08–10. In isolated workflow copies, two independent changes to required conditions rejected a valid build while 51 tests passed. Renaming the final job also went undetected. Tests now evaluate the actual job rules and identities. All 17 deliberately broken copies failed the new checks. The original, a blank-line edit and a dependency reorder passed.

### D-220 The Hermes installer smoke test depends on the caller's profile   Severity: P2   Status: Candidate

Audit 395, 13.13. The on-demand fixture and installer resolved an empty home setting differently. The fixture now isolates the home directory before any installer operation. The explicit smoke test verifies that repeated installation preserves unrelated settings.

### D-219 Full import accepts unrelated objects   Severity: P1   Status: Candidate

Audit 395, 03.01 and 19.02. Import used the ordinary configuration defaults even for an empty object. Profile validation now precedes saving. Tests cover unrelated objects, compatible exports, a stale preview, failed persistence and the recording and retention controls in the reused window.

### D-218 An archive confirmation can refer to a different meeting after a list refresh   Severity: P0   Status: Candidate

Audit 395, 17.01. The previous confirmation resolved a row number against the current list. In `archive_actions.rs`, `archive_callbacks_never_redirect_an_action_after_sqlite_reorders_the_rows` moves meeting B into meeting A's row in SQLite. Both deletion and summary replacement reject stale confirmations, even before the refreshed list is displayed. The test observes authorized actions without deleting real meetings.

### D-217 The system channel selection can disagree with session delivery   Severity: P1   Status: Candidate

Audit 395, 16.35. The system switch previously changed the displayed state without consistently gating both consumers. In `slint_session.rs`, `muted_channel_never_reaches_the_recorder_or_stt` verifies the recorded tracks and the speech input for each channel. `blocked_forwarder_rechecks_each_input_and_session_before_send` covers mute, pause, Stop and a new session while the queue is full.

### D-216 Startup diagnostics include the speech address or model directory   Severity: P2   Status: Candidate

On `85a66c11`, starting the host with a custom Whisper or GigaAM configuration inserts the full server address or folder into the local startup log. An older configuration can even contain a URL with credentials. Log the backend and configuration state only. Verify on a synthetic profile without printing any URL or directory.

### D-215 An external speech service can start the bundled Whisper process   Severity: P1   Status: Candidate

On `85a66c11`, the host checks for a port substring when deciding whether to launch or restore Whisper. With the bundled model installed, a remote endpoint on that port or an unrelated URL containing that text can load a second local model at startup or when switching answer models. Require the local API route and an unauthenticated configuration. The bundled process uses no token.

### D-214 Switching Whisper servers can forward a key to the wrong service   Severity: **P0**   Status: Candidate

On `3abf9396`, switch the address of an authenticated Whisper server to another loopback test server. The saved settings still contain the first server's test key. The connection check at the new address receives it. The local setup path can also replace the address without clearing the key. Scope each key to its saved address, reject key edits for an unsaved address, and ignore stale connection results. Use only synthetic credentials for this test.

### D-213 Failed speech settings can be silently committed by a later save   Severity: **P1**   Status: Candidate

On `3abf9396`, deny a settings write. Select the cloud service from Whisper and change recognition from Russian to English. Both selectors show unsaved choices. Saving the provider after storage recovers also writes the previously rejected language. Keep the previous configuration on failure, restore the selectors and show a warning.

### D-212 Profile selector can show the wrong owner of the notes   Severity: **P1**   Status: Candidate

On `3abf9396` in both languages, start in profile A. Deny a switch to B, select C successfully, move it to the trash and restore it. The picker displays B while the editor and configuration point to A or C. Adding D after selecting A also leaves the label on A, even after reopening. Keep the displayed name synchronized with the committed selection and the refreshed list, including a rejected switch.

### D-211 A failed speed change affects the next read   Severity: **P1**   Status: Candidate

On `b9497aa9`, refuse a settings write while selecting 1.5x instead of 1.0x. The window shows 1.5x without a warning even after reopening and the in-memory setting differs from disk. Only publish a speed after a successful write. Restore the previous preset and report a failed write. A later successful choice must clear that warning.

### D-210 The voice controls can show a local engine for a subscription voice   Severity: **P1**   Status: Candidate

On `b9497aa9`, open the online catalogue from Tera. The engine field shows the local Nini label after the list changes order. A denied voice stays on screen and reopening can label Tera as online. Keep engine, voice and speed controls bound to the host on selection, rejection and reuse. Check both languages with empty and populated catalogues and a denied voice trial.

### D-209 A delayed Shift release can leave a Mac selection unread   Severity: **P1**   Status: Candidate

On `7bc04077`, a focused field kept its 12 selected characters but the read-aloud shortcut copied none. In the Slint event trace the synthetic copy chord arrived after macOS reported all modifiers up and before Slint received Shift release. Reconcile the window's modifier state with the physical release before copying. Test both Shift keys, retained selection and clipboard restoration.

### D-208 Archiving a small recording misstates its size and savings   Severity: P2   Status: Candidate

On `3381afdc`, archiving a quiet minute of WAV audio shows a nonempty recording as 0.0 MB. The same command offers to compress Opus even though archiving preserves its bytes. Use smaller units, explain both formats and report the net size change across the selection, including files that grew.

### D-207 A screenshot test can report success for the wrong settings   Severity: P1   Status: Candidate

In `b2a466df`, the test button probes the last saved server even when the editor shows another one. A late reply can also overwrite a newer result. Probe the visible draft without committing it, scope the key as on save and only display the result while the same check is still current.

### D-206 A recording can fail silently   Severity: P1   Status: Candidate

In `fe34224a`, recording startup, write, back-pressure and finalization failures are logged only. Report incomplete recordings independently of speech recognition and always finish the unaffected channel.

### D-205 A late projector download can reroute screenshots   Severity: P1   Status: Candidate

In `fe34224a`, changing the answer or screenshot server during a 26B projector download can restart the old model and enable the wrong route. Recheck the selected managed process and both routes before activation and before saving.

### D-204 A repeated read-selection shortcut can read the old clipboard   Severity: P1   Status: Candidate

In `fe34224a`, two overlapping delayed clipboard restores can read one another's contents. Serialize selection requests through the final callback, including early returns.

### D-203 Reassigning redo can break editing   Severity: P2   Status: Candidate

In `fe34224a`, the shortcut editor accepts the modified Z combinations that Slint uses for redo. Reserve them alongside undo and copy.

### D-202 A legacy WAV repair can interpret metadata as sound   Severity: P2   Status: Candidate

In `fe34224a`, extra RIFF chunks after the data block are counted as PCM by the repair sweep. Preserve valid trailing metadata without searching for arbitrary markers inside samples.

### D-201 Local engine activation can report success after a failed save   Severity: P1   Status: Candidate

In `fe34224a`, the local model, context and engine handlers can publish a new model before persistence succeeds, or mark an obsolete start as ready. Commit the current route only after it is saved and recover the owned process on failure.

### D-200 A separate screenshot key can follow a changed bridge   Severity: P0   Status: Candidate

In `fe34224a`, the macOS bridge editor forgets the previous address of a separate screenshot token, including when screenshot analysis is off. Pin the old address before publishing the new bridge.

### D-199 Long pauses shift one recording relative to the other   Severity: P1   Status: Candidate

On `fe34224a`, the legacy ten-minute gap and thirty-minute total padding caps in `recorder.rs` discard time on only one track. A fifteen-minute pause can advance later speech by five minutes.

### D-198 Delayed PTT commands can outlive a compositor reload   Severity: P2   Status: Candidate

In `fe34224a`, a delayed press sender can arrive after the reload handler ran with an empty hold and Hyprland lost the release. The binding ID still matches. Reject commands from the old registration.

### D-197 A failed unbind check can leave a shortcut falsely active   Severity: P2   Status: Candidate

In `fe34224a`, a failed query after a successful unbind can roll back the replacement without restoring the old binding. Reconcile the actual binding before advertising success.

### D-196 Installer can leave mixed Omarchy versions on failure   Severity: P1   Status: Candidate

In `fe34224a`, installation replaces the daemon before parsing the plugin manifest and accepts incomplete packaged speech files. Stage and validate the package before replacing the installed files.

### D-195 Cleanup can remove an unrelated branch or a newer remote tip   Severity: P0   Status: Candidate

In `fe34224a`, the cleanup script accepts a merge to any branch and deletes by name only. Restrict proof to the default branch and check the expected tip when deleting. Preserve independent prerelease families.

### D-194 Windows release can pick an old binary   Severity: P1   Status: Candidate

In `fe34224a`, a custom Cargo target directory redirects the host build while the installer still packages the default output. Use a single explicit build directory.

### D-193 Interrupted recordings can abort a summary after starting speech recognition   Severity: P1   Status: Candidate

In `fe34224a`, a zero-length Opus track from a crash before the first page makes the reader fail even when the other channel is valid. The second file is only opened after processing the first. Protect both tracks from maintenance and check them before sending audio.

### D-192 Changing the screenshot server can retain another server's key   Severity: **P0**   Status: Candidate

In `fe34224a`, a verified change of the local answers server on macOS pins the prior image route on disk but leaves its address blank in the open form. Saving the unchanged form drops the pinned address and keeps its key. Reproduced with synthetic profiles in both languages. Save the connection together, match the effective addresses, and refresh the form after a switch.

### D-191 A lost Hyprland release leaves a recording shortcut held   Severity: P2   Status: Candidate

On 4483d76e the compositor can clear a push-to-talk binding on reload. The host still remembers its press after recording has stopped. A delayed press can also follow its release because the two bindings start independent senders. Cancel a pending keyboard recording on reload without submitting the partial recording. Clear the hold after the recording deadline and do not let an unrelated key release stop a recording started on the panel.

### D-190 Reading selected text can overwrite a macOS input   Severity: **P0**   Status: Candidate

On `23e65e43` and `4483d76e`, select the 12-character sample in the profile name field and press Shift+Option+1. Slint replaces the selection with a single letter and reports zero characters copied. A native AppKit text view keeps the text intact. Send the normalized copy chord directly to the focused Slint window. For other applications, send both Command modifier transitions around C. Verify that each view retains the sample and copies all 12 characters.

### D-189 IPv4-mapped loopback aliases bypass managed Vision credential cleanup   Severity: P0   Status: Candidate

In `e83cd44b`, `local_ai/model_state.rs` tests IPv6 loopback without examining mapped IPv4. Classify mapped IPv4 loopback on the same port as local when protecting credentials. Keep the server ownership allowlist separate.

### D-188 A managed listener can receive a previous server's Vision key during a switch   Severity: P0   Status: Candidate

In `e83cd44b`, `settings_local_ai.rs` starts Strata before saving the new settings. `settings_vision.rs` can resolve the previous key during loading. The earlier 0.42 code also has separate launch and save operations. Reserve the port before spawning, protect in-flight authenticated requests and recheck at send time. Pin or clear saved keys on route changes. Use fixture credentials only.

### D-187 A live gateway model masks an edit to the saved route   Severity: P2   Status: Candidate

On `5dd5a328`, `config.rs::same_answer_and_vision_routes` resolves both saved models to the same live value. A delayed check can then accept an edited route. Compare the saved gateway fields as well when either active channel uses Ninitux AI.

### D-186 Subscription routing test depends on concurrent gateway tests   Severity: P2   Status: Candidate

On `5dd5a328`, `ai/subscription_answers.rs` checks the saved model through a resolver that prefers the live model. Guard reads with the same test mutex as the live-state writers.

### D-185 A successful retry after HTTP 503 can leave Ninitux AI unavailable   Severity: P1   Status: Candidate

On `5dd5a328`, `ai/control.rs` discards the generation of a failed or non-replacing probe. The regular retry in `ai/completion.rs` cannot publish its success. Carry the generation for every accepted probe, keeping an immediate retry exclusive to a changed model.

### D-184 Weekly gitleaks scan fails on 10 historical DLL SHA-256 hashes   Severity: P2   Status: Candidate

Full-history `security.yml` gitleaks runs failed on 2026-12-07, 2026-12-14, and 2026-12-21 on ten 64-hex DLL SHA-256 checksums in commit `0d1f9e214d418e251e6d8bcd65eae72ab9e5ad95` (`docs/agent-map/reconciliation/powershell-parser-provenance.json`, lines 43, 75, 85, 90, 262, 334, 369, 506, 513, 572). Added `.gitleaksignore` with those exact 10 fingerprints while keeping `generic-api-key` active everywhere else (verified locally: 0 leaks on that commit, synthetic secret still rejected).

### D-183 F8 capture overlay accumulates duplicate adapter entries in Slint MCP   Severity: P3   Status: Candidate

Repeated F8 opens accumulate duplicate window entries in `i-slint-backend-testing` (`scripts/slint_mcp.py windows` reported 92 rows while one bar was visible). Deduplicated `windows()` in `scripts/slint_mcp.py` by `rootElementHandle`, retaining the newest entry per unique window.

### D-182 Failed tile opacity save mutates in-memory config and UI slider   Severity: P3   Status: Candidate

In `settings_controller.rs`, `on_tile_body_opacity_changed` mutated `c.tile_body_opacity` before `config::save(&c)` and returned on disk error without reverting the UI slider or config, leaving them out of sync with live tiles. Now saves a cloned `Config` first and reverts `tile-body-opacity` on failure.

### D-181 Post-release cleanup can auto-merge unrelated open green PRs   Severity: P2   Status: Candidate

`scripts/post-release-cleanup.ps1` iterated all open PRs and merged any non-draft green `CLEAN` PR during `-Apply`, risking unintended merges of unrelated feature or Dependabot PRs. Removed automatic merging from cleanup: it now only closes open PRs whose exact head SHA is already an ancestor of `origin/master`, and leaves all other open PRs untouched.

### D-180 TeraTTS broken-pipe writes bypass the crash counter and fallback limit   Severity: P2   Status: Candidate

In `overlay-backend/src/tts.rs`, `Sidecar::write_raw` cleared `stdin` and `proc` on broken pipe without reaping the child or incrementing `crashes`, preventing repeated pipe failures from reaching `TERA_CRASH_LIMIT` and falling back to Piper. Unified dead/broken-pipe child handling in `record_dead_child`, refused Tera respawn once `crashed_out()`, and added a unit test with a fake sidecar closing stdin.

### D-179 Journal queue is unbounded and recovery skips journals over 16 MiB   Severity: P2   Status: Candidate

`overlay-backend/src/journal/writer.rs` used an unbounded `mpsc` channel, updated counters before flush durability, and ignored send errors; `recovery.rs` returned `None` whenever a journal exceeded 16 MiB. Replaced the writer queue with a bounded queue (`1024` events / `8 MiB`) with a dedicated shutdown slot, async backpressure (`write_async`), post-flush counter updates, explicit unsaved status + UI error tiles on stall/shutdown failure, and streaming `BufReader` recovery with a 2 MiB per-line cap (covering unfinished and completed journals > 16 MiB).

### D-178 Managed local-AI servers on macOS survive parent SIGKILL   Severity: P2   Status: Candidate

On macOS (`overlay-backend/src/local_ai.rs`), `spawn_owned` had no parent-death mechanism, so fake `llama-server` and `whisper-server` children survived parent `SIGKILL` (confirmed on `b780a6fd`). Added a per-child macOS `/bin/zsh` `zselect` pipe supervisor in `spawn_owned` that verifies `lstart` + `pgid == pid` before terminating `-pgid` on parent pipe EOF, cancels cleanly in `terminate_child_tree`, and added macOS unit tests.

### D-177 Retention can remove the just-opened transcript   Severity: P1   Status: Candidate

On `5bc40fa5` a previous file dated in the future can sort ahead of the
new session. With a one-session limit the open journal can disappear.
Reserve a place for the new session before pruning the older files.

### D-176 Restoring a card revives a cancelled question   Severity: P1   Status: Candidate

On Windows `1b237c13` closing a read-aloud card during an answer and
restoring it leaves the cancelled question and a permanent ellipsis in
both languages. Restore the last completed conversation and ignore any
callbacks queued before closing.

### D-175 A pronoun can attach to another card on two generic verbs   Severity: P2   Status: Candidate

On `5bc40fa5`, “What does it use and how does it work?” can prefer an
unrelated card containing “use” and “work”. A bare reference should take
its subject from the preceding turn. Do not use those verbs as evidence.

### D-174 Reusing a session name can mix unrelated recordings   Severity: P1   Status: Candidate

On `5bc40fa5` a repeated timestamp can append to an older journal and
a recorder reports success even if a previous channel prevents creation.
A microphone from one recording and the system channel of another can
then appear together. Allocate a unique journal and reject existing
recordings before starting a writer.

### D-173 Closing Settings can leave the microphone recording   Severity: P1   Status: Candidate

On `bdad39ad` closing the reusable Settings window during dictation hides
the only Stop button. End capture on close and let the pending transcript
reach the same unsaved draft. Reopening or closing again must never start
another recording.

### D-172 Profile editing assumes an interview in Russian   Severity: P2   Status: Candidate

On `5f0c5d07` automatic editing requests an interview profile in Russian
for every template and language. The local endpoint check also rejects
subscription answers, which have no user-entered address. Keep the
original purpose and language and use the Settings readiness check.

### D-171 The follow-up guard looks in the old controller   Severity: P3   Status: Candidate

The Windows check on `1b237c13` still expects a separate submission
callback in the host. Verify that both ordinary and read-aloud tiles use
the shared text and voice handlers and retain restoration coverage.

### D-170 Push-to-talk errors can look like a silent recording   Severity: P2   Status: Candidate

On `5f0c5d07` a system recording failure becomes an empty sample and most
microphone failures end without a visible message. Show a short error for
the current recording, keep device details out of logs and avoid polling
a result queue while idle.

### D-169 Failed connection tests can log private details   Severity: P2   Status: Candidate

On `5f0c5d07` the connection test logs the original error, including
addresses and local paths. Log only the same generic reason that the
user can see. Keep the existing failure categories.

### D-168 An open editor can address a different profile after import   Severity: P1   Status: Candidate

On `e410ee1f` replacing profiles A and B with A and C can leave B in
the picker while a click selects C. A pending trash action can also
target a replacement. A missing active name can block every selection.
Clear dangling names, refresh idle editors and reject outdated selections
without discarding a pending draft.

### D-167 Import can drop the first saved notes from an older version   Severity: P1   Status: Candidate

On `e410ee1f` importing a full settings file bypasses the migration of
unnamed notes. Creating a new profile then overwrites them. Apply the
same migration as at startup before saving the imported settings.

### D-166 Dictation can land in the wrong profile   Severity: P1   Status: Candidate

On `5f0c5d07`, Stop releases the profile picker before transcription
finishes. The reply appends to whichever profile is visible at that time.
Dictation and automatic editing can also run together and overwrite each
other's results. Keep the editor assigned to one task until its result arrives.

### D-165 Automatic recording maintenance can change unrelated files   Severity: P2   Status: Candidate

On `5f0c5d07`, startup attempts to repair every WAV file in each session
directory. Automatic cleanup recursively removes that directory, including
personal notes or imported audio. Restrict maintenance to the two recorder
channels and their playback metadata. Keep unrelated files out of the budget.

### D-164 A late connection can cancel Quit on Omarchy   Severity: P2   Status: Candidate

On `5f0c5d07` the service clears the saved stop request on any connection.
The first attempt also ignores auto-connect, and pressing Start again can
replace a live connection with pending replies. Keep the stop request until
an explicit Start and finish stopping a daemon still starting up.

### D-163 Preparing a profile can discard a newer draft   Severity: P1   Status: Candidate

On `5f0c5d07` the Hermes callback repopulates the editor even after an
error. A delayed reply can overwrite another profile with the same name
and the status ignores write failures. Preserve edits, isolate collisions
and announce success only after a successful save.

### D-162 External profile updates can report success without saving   Severity: P1   Status: Candidate

On `5f0c5d07` a bridge update changes the in-memory profile even if the
write fails. Editing an already active profile without a new activation
also leaves its previous text in use. Persist and publish the change together.

### D-161 First saved notes can disappear on profile creation   Severity: P1   Status: Candidate

On `5f0c5d07` saving text without a named profile does not create one
until restart. Adding a profile before restarting replaces the only copy.
Keep the first saved notes available in the picker immediately.

### D-160 Closing all cards can leave archived speech playing   Severity: P2   Status: Candidate

On `5f0c5d07`, an archive card owns a speaker ID but has no AI conversation.
Bulk close and eviction ignore that speech. Check the active card itself
when closing a card and keep unrelated playback running.

### D-159 A closed card can continue recording   Severity: P1   Status: Candidate

On `5f0c5d07`, closing a card during voice follow-up does not signal its
microphone. The watchdog can stop it much later, transcribe it and route
a delayed result into a reopened conversation. Cancel the recording and
transcription with the card and reject results from a previous request.

### D-158 A follow-up can lose its topic or reuse the wrong card   Severity: P2   Status: Candidate

On `5f0c5d07`, the hybrid detector opens a separate card for a reference
classified as a task. It can also attach a new topic on one shared word.
The local 0.8B replay picked 26 of 36 expected destinations. Check current
and previous speech against recent cards, keep ties separate, and preserve
the original transcript and readiness decision.

On `49e2028d`, a ready standalone question bypasses destination selection
in the queue. In a synthetic bus/tram pair both questions start a new card.
An unconditional second choice also breaks `db-04` and `db-05` in the
routing corpus. Preserve explicit topic changes and keep a tie unresolved
unless the previous turn identifies one of the tied topics and the model
agrees. In a three-card review case, a previous mention of a bus station
could otherwise override a tie between two backup topics. A stopped target
server can also leave an offline run scoring default choices as successes.
Reject that run while keeping live questions available.

### D-157 A model may inherit another engine's settings   Severity: P2   Status: Candidate

On `5f0c5d07`, an old Maya recipe overrides a new model's request format.
The fit check also ignores engine restrictions and can require GPU memory
for a supported CPU fallback. Resolve the current model and backend first.

### D-156 Cancelling a gateway connection can stall   Severity: P2   Status: Candidate

On `5f0c5d07`, resolving the automatic model waits on the gateway even after
cancellation. Include the model list request in the readiness cancellation
path and keep the previous engine on a cancelled switch.

### D-155 Switching a managed model can cancel its own launch   Severity: P1   Status: Candidate

On `5f0c5d07`, legacy llama.cpp and Strata launchers invalidate the pending
catalog operation when stopping the old engine. Separate releasing a previous
engine under the lifecycle lock from an explicit stop. The latter must also
cancel pending work. Keep ownership if the engine refuses to stop.

### D-154 Earlier playback masks can overflow at a later seek   Severity: P2   Status: Candidate

On `5f0c5d07`, a mask ending before the requested audio block subtracts a
larger window start before the overlap check discards it. A short WAV with
a large declared length also makes the decoder repeat errors until the
declared sample count is reached. Stop at the first incomplete sample.

### D-153 An incomplete WAV header can outlive startup repair   Severity: P2   Status: Candidate

On `5f0c5d07`, a correct data length hides an incorrect RIFF length. Share
the PCM format checks with the lossless archive and repair only whole frames
under the recording lock.

### D-152 An old directory can contain a live recording   Severity: P1   Status: Candidate

On `5f0c5d07`, retention checks the directory timestamp alone. Writing more
samples does not necessarily change that timestamp. The recording thread
also holds no archive lock. Exclude busy or ambiguous paths, include channel
timestamps and recheck immediately before deletion.

### D-151 Closing an automatic answer can leave speech playing   Severity: P2   Status: Candidate

On `5f0c5d07`, automatic and F3 answers close without stopping their
speech. The separate voice tile handler stops speech for the conversation.
Use the same cancellation path for every live answer.

### D-150 The last desktop remains in memory after F8   Severity: P2   Status: Candidate

On `5f0c5d07`, hiding the persistent picker retains the Slint image and the
raw desktop captured by the callback. Both survive even after cancellation.
Release both on selection, Esc, right-click, a tiny drag and repeated F8.

### D-149 Windows F8 selection fails on the first drag   Severity: **P1**   Status: Candidate

On `5f0c5d07` the Windows picker opens, but a native drag from (145,246)
to (505,366) shows no outline and sends no image in either language.
Right-click and Esc work. A separate Slint input test also lost a fast
drag when no intermediate movement was delivered.

### D-148 Basalt command targets a different CLI   Severity: P1   Status: Candidate

The catalog candidate based on `aa73507d` supplies a directory as the model
and uses unsupported server flags. Basalt 0.7.3 expects a .basalt file,
`--alias` and `--max-context`. Its CLI rejects the doctor subcommand.
Verify the installed runtime with a real answer before selecting the model.

### D-147 Cancelling a first local STT download can strand a cloud user   Severity: P1   Status: Candidate

On `db2a9ae16`, selecting GigaAM in Settings persists the provider before any
model exists. Cancelling the first download can leave the next session with
no usable recognizer. Defer switching until installation or a valid folder
save succeeds. Keep the connection test tied to the selected, active model.

### D-146 macOS update page kept the old Backup heading   Severity: P3   Status: Candidate

On `f08674935`, Mac mini Slint MCP screenshots in English and Russian showed
the new Updates card and selected Updates item under the old Backup heading.
Use the shared selected-tab title; leave the Backup and transfer card intact.

### D-143 Existing app-TTS masks retain broad Unix permissions   Severity: P2   Status: Candidate

On `80c0ff9a`, a synthetic `SessionRecorder` run appended a span to an existing
`0644` mask without changing its mode. The mask records source and sample
intervals, not speech. Restrict the opened regular file to `0600` before
appending; do not truncate it or change directory permissions. This is not a
retroactive migration for recordings that are never opened for append again.

### Boosty Windows baseline loses the built widget artifacts   Severity: P2   Status: Candidate

The VM100 `f73a365ff` build completed on December 2, 2026, but the capture
runner stopped with `Cannot identify the exact host Cargo fingerprint` and
produced zero PNGs. The runner now selects the executable and widget inputs
from Cargo JSON build messages instead of inferring private fingerprint names.

### D-115 Windows cutoff test uses unrepresentable clock precision   Severity: P2   Status: Candidate

The direct Windows test run on `b5647d5c` reached 935 passing backend tests and
failed `tts::byo::tests::stops_at_start_of_january_6_2027_utc`. The test subtracts
one nanosecond, below Windows `SystemTime` precision, so the test input can
equal the cutoff. Use a representable preceding time while retaining the exact
cutoff assertion and leaving provider behavior unchanged. Native retest pending.

### D-113 Subscription and manual setup can leave users stuck   Severity: P1   Status: Candidate

Static review of the unintegrated December 2 Boosty presentation patch found
four issues: a verified alternate answer model cannot finish text-only after a
speech failure; the manual shortcut page has no way to finish; testing a voice
stops P100 approval polling; and Basic Settings implies call readiness and links
its audio check only to STT. Preserve model and voice checks independently,
offer an honest manual exit and text-only finish, and point the Basic call
audio action at Diagnostics. Native reproduction and verification are pending.

### D-112 Model selection and unverified address changes on Windows   Severity: P2   Status: Candidate

At `bec57305`, Settings displayed row zero for an empty model selection. A
model-list reply could also replace a newer endpoint's list. The local Connect
button saved an address before its test ran. The candidate keeps address,
credential and model edits in a draft and applies them after a real answer.
Regression checks cover selection, bearer scope, failure and request ordering.

### D-111 Dependency fixes in the Windows product lockfiles   Severity: P2   Status: Candidate

The 2026-11-29 OSV comparison found affected `event-listener` 5.4.1,
`memmap2` 0.9.10, `rustix` 1.1.4 and `webpki-root-certs` 1.0.9 in the
checked-in host or speech sidecar dependency graphs. The last ships a root
store containing distrusted emSign intermediates. Dependency presence alone
does not establish runtime reachability. The affected quick-xml 0.39.4
parents in this lockfile are wayland-scanner and zbus_xml.

[Event listener](https://rustsec.org/advisories/RUSTSEC-2026-0221.html) ·
[Memory mapping](https://rustsec.org/advisories/RUSTSEC-2026-0186.html) ·
[Rustix](https://rustsec.org/advisories/RUSTSEC-2026-0486.html) ·
[Root certificates](https://rustsec.org/advisories/RUSTSEC-2026-0383.html)

### D-110 Engine setup failure sends the user back to model selection   Severity: P2   Status: Candidate

The Windows 10 wizard on `9d421fde` downloaded the exact 491,400,032-byte Qwen2.5 0.5B GGUF into a new library. After checking the file it showed “No working model was found” and offered another model or a server. The library contained the weights and no engine. A repeated run using the same weights and a copy of the previously verified CPU llama.cpp engine reached the speech step, installed GigaAM and answered the first question. The precise failure inside the engine installer was not captured. The wizard discarded the failed setup stage when presenting the next action. Show which component failed and offer to retry that component while retaining the verified weights.

Candidate: `automatic/models.rs` now keeps a structured weights/engine/launch failure. Engine and launch failures replace the download source with `Model::Retry`, which keeps the on-disk file and a flag saying whether this run hashed it; phase 2 retries that path without a new planner request, weight download or saved-route change. A generic library file is not labelled verified. A download failure keeps the staged file and says that the retry resumes it. Regression tests cover the stage split, the retry path and the distinct messages; the native gate was not run on the DSH control plane.

### D-109 Local fallback can recommend a vision model for a text call   Severity: P2   Status: Candidate

On Windows 10 with a Ryzen 7 8845HS, 16 GiB RAM and CPU inference, the empty-goal wizard on `9d421fde` displayed a planner error followed by an installable Qwen3-VL-8B Q4_K_M proposal totalling 4,820 MiB. The new model directory was empty. The earlier controlled Go plan on the same hardware offered a 2,407 MiB 4B text configuration. The fallback searches the Hub for “instruct”, excludes “coder” and budgets file sizes. It has no text-call latency qualification. The 8B model was declined and its response time was not measured.

Candidate: empty-query discovery no longer searches Hugging Face by download count. `automatic/catalog.rs` pins the measured text-only Qwen3-4B-Instruct-2507 Q4_K_M source and selects it for a known 12 GiB-or-more class; a supported GPU with 8 GiB or more VRAM and 16 GiB or more RAM consults Strata's own catalogue instead, and otherwise the wizard offers the verified route or a concrete manual path. Existing vision and historic test files (Qwen 0.5B, SmolLM) stay in the manual search. A user-named model or link still opens the live catalogue. An explicit local/offline request skips the planner, the Strata feed, the live Hugging Face catalogue and any AI model or llama.cpp engine download, and uses only already ready local routes. Regression tests cover the hardware selection, the 8 GiB/unknown-RAM no-download path, the manual-only filter and narrow local-only detection; the native gate was not run on the DSH control plane.

### D-108 Setup request failure offers no recovery on first run   Severity: P2   Status: Candidate

On a fresh Windows 10 profile on `9d421fde`, submitting a short Russian call goal with the optional subscription field empty displayed only “The setup assistant could not use this request.” The wizard offered no explanation or action specific to that error. With a blank goal a later run displayed the same error alongside a usable local proposal. An explicitly malformed subscription link produced its own validation message. The HTTP failure class for the goal request was not captured.

Candidate: a planner failure now keeps the call description and the local candidate list. The wizard appends unlisted candidates so a verified route cannot be dropped, keeps a real-probe-verified route (server or already working local model) first unless the goal explicitly asks for local/offline work, and shows the failure plus the next real button (`Install and test`, `Record the verification phrase` or `Connect a model server`). A saved identity, no new link, an empty goal and a verified route skip the planner request entirely. Regression tests cover the notice, the order merge and narrow local-only detection; the native gate was not run on the DSH control plane.

### D-107 Incomplete manual setup loses its place on restart or entry to Settings   Severity: P2   Status: Candidate

On `9d421fde`, selecting fully local mode from a fresh Windows 10 wizard, advancing to the AI check, closing the wizard and quitting the client produced only the bar at the next launch. Reopening the wizard from Interface in Settings returned to the initial automatic page. Opening diagnostics from the manual summary likewise closed the wizard. First-run display in `app_bootstrap.rs` depends on absence of the configuration file, which choosing a mode creates. The automatic speech checkpoint is a separate path.

Candidate: first-run detection now uses explicit complete/pending markers instead of the presence of `config.json`; choosing a mode no longer ends first-run. `wizard.rs` stores the current step, mode, manual/P100 surface (never the subscription link) in a private `setup-wizard.progress.json`, restores it when the window is reopened from Settings, and writes the completion marker only from the explicit Finish action. Closing through Settings or Diagnostics keeps the saved step. Regression tests cover the first-run decision; the native gate was not run on the DSH control plane.

### D-106 Skipping all manual checks reports call readiness without audio devices   Severity: **P1**   Status: Candidate

On `9d421fde` on clean Windows 10 with zero audio devices, six presses of Skip in the manual wizard reached “Done” and “Start working”. Both AI and STT were blank, while microphone and system audio said “configured”. On the same machine, advancing with Next instead produced four failures including both devices and the “Almost done” heading. The summary in `wizard.slint` checks for failed probes, and `refill_wizard_summary` falls back to configuration for skipped probes. Acceptance requires distinguishing skipped audio and a successful live probe on the final screen.

Candidate: the summary says “Done” only when all four live probes are green. A skipped or still-running check shows “Not verified” instead of the configured fallback, an incomplete run says “Setup is not finished”, and the final action is labelled “Start anyway” until every probe passes. `refill_wizard_summary` no longer uses configuration as proof of a skipped check. Regression tests and the native UI gate for this exact revision were not run on the DSH control plane.

### D-105 Model verification appeared stuck at 100% during Windows setup   Severity: P2   Status: Candidate

On Windows 10, build `04505484` displayed “GGUF: 100%” from 12:00:48
until 12:03:07 UTC on November 29, 2026, while checking the recommended
2,497,281,120-byte model file. The checksum reader did not report progress
or inspect cancellation until it finished. The candidate reports a separate
verification percentage, honours Stop between reads, and retains staged bytes
for a retry.

Windows live check on `9d421fde` confirmed Stop at 4% within two seconds.
The next run verified and published the same file with its original size,
mtime and NTFS file ID. A 38-second interval remained between the last
checksum progress and the first engine-download progress during a concurrent
native build.

### D-104 Strata per-run logs retain permissive POSIX modes   Severity: P2   Status: Closed
Evidence: master de3c3450 uses File::create for suflyor-setup.log and suflyor-server.log in local_ai/strata.rs. Ordinary creation is subject to umask and reopening an existing 0644/0664 file retains its mode. The server launcher is shared; the setup path is Windows/Linux-only, not a macOS installation feature. This is a file-creation contract gap, not an observed leak or a claim that Strata inference was run on macOS. Both #321 commits are Jules-authored; human #313 does not touch strata.rs.
Fix plan: preserve per-run truncation while creating/restricting the opened file to mode 0600 before truncation or returning a writer. Preserve setup's optional-log fallback and server's required-log failure. Cover both names, new and broad existing files, repeat-run truncation and deterministic restriction failure with synthetic fixtures. Omit #321's append semantics and unrelated lockfile update; retain all admission policy.
Closed by: #354 (master 9945e737921c8a9fcf84ef30674e1467b0fcee7e; complete CI 46405689502 and security 46405689375 passed, verified 2026-11-30). Independent review approved exact 374a2adb; Windows and physical macOS checks passed with synthetic new/existing-file, repeat-run and injected-failure regressions. Failure to restrict permissions preserves old bytes; setup omits its optional log and server launch fails. Symlink-follow behavior is unchanged. Source #321 was closed as replaced; no dependency or policy change was taken. Completed evidence is indexed in HISTORY-INDEX.md.

### D-103 Diagnostic export filter misses prefixed credential assignments   Severity: P2   Status: Closed
Evidence: master 03da0e54 `diagnostics.rs::labelled_secret` recognizes generic bearer/API-key labels and groq_api_key, but not seven existing prefixed config fields. While scanning `vision_local_bearer=synthetic_value`, the suffix starts mid-identifier and is skipped, so the public export redactor retains the assigned value. Both report and log exports call this filter. This is a confirmed filter-contract gap; no real credential/log/config was read or observed leaking. Source #322 is Jules-authored. Human #313 covers only three labels and its branch remains unchanged.
Fix plan: recognize the seven config field names at identifier boundaries with explicit colon/equal assignments; preserve legacy whitespace-only masking and non-secret status/error text. Use only synthetic regressions. Do not take the source PR's global delimiter restriction or unrelated lockfile updates.
Closed by: #350 (master 43b3d3ec903bec947b51e197b4683f0743af5b26; complete CI 46251598725 and security 46251598721 passed, verified 2026-11-29). Independent DeepSeek review approved the exact b6175993 candidate; physical Windows/macOS tests passed with synthetic fixtures. Existing generic whitespace-only masking and readable status messages remain covered. Source #322 and subset #311 were closed as replaced; no advisory exception was added. Completed evidence is indexed in HISTORY-INDEX.md.


### D-102 SHA-2 ARM64 round-constant loads violate pointer provenance   Severity: P2   Status: Closed
Evidence: source bot #342 proposes sha2 0.11.1. Upstream RustCrypto/hashes#922 and the published 0.11.1 changelog fix AArch64 constant loads to satisfy Stacked Borrows; 0.11.0 passes a reference to one element into a four-word vector load. Suflyor's hash verification runs on physical ARM64 macOS. This is an upstream correctness/undefined-behavior repair, not a claim of an observed exploit or a new RustSec advisory.
Fix delivered in #345: require sha2 >=0.11.1 in the backend and update the host lock using the official archive checksum; APIs/dependency ranges are unchanged, and MSRV1.88 fits the native toolchains. Keep other optional #342 updates out of this candidate; both native targets pass. The whole upstream patch also includes RISC-V/MSRV and internal backend refactors; public APIs/features/dependencies remain unchanged.

Closed by: #345 (master 4e3f53c66f6888c446b70ee2b188b527a3e18f80; complete CI 46151028388 attempt 2 and security 46151028411 passed, verified 2026-11-28).

### D-101 URL origin recursion in current locked dependency graphs   Severity: P2   Status: Closed
Evidence: native cargo-deny on candidate 1b18f59e reports RUSTSEC-2026-0592 for url 2.5.8 in the host, backend and TTS build graph. RustSec and upstream servo/rust-url#1186 identify unbounded nested blob-origin recursion; url 2.5.9 removes it. No exploit against user inputs was attempted and product reachability is not asserted.
Fix delivered in #345: retain the upstream security release, update both committed locks and set the backend's transitive resolution floor; verify all three graphs and affected native gates. No advisory/policy suppression.

Closed by: #345 (master 4e3f53c66f6888c446b70ee2b188b527a3e18f80; complete CI 46151028388 attempt 2 and security 46151028411 passed, verified 2026-11-28).

### D-100 Current dependency graph fails newly issued maintenance advisories   Severity: P2   Status: Closed
Evidence: exact 0ebef239 native macOS audits: backend exits 1 for RUSTSEC-2026-0542 (humantime 2.4.0 via env_logger 0.10.2/transcribe-rs 0.3.12); locked host exits 1 for that advisory and RUSTSEC-2026-0543 (chrono 0.4.44 via i-slint-core 1.17.1). TTS audit exits 0. Both advisories were issued 2026-11-17, cover all versions and have no patched versions; they are unmaintained notices, not a demonstrated exploit. Directory fmt/regressions/backend tests and Windows targeted gate pass, but admission fails security policy.
Investigation: transcribe-rs 0.3.12 uses env_logger only in tests/examples, yet declares it as a normal dependency; a development-only correction could remove that product edge. Upstream main still has that declaration. This alone cannot fix host admission: chrono is a non-optional Slint dependency (also used by its no_std calendar helpers), with more features pulled by std. Published i-slint-core 1.19.0 still requires chrono 0.4. A feature switch or patch-version bump does not remove the edge. The existing STT/ORT exact pins must also remain compatible.
Original decision: preserve the narrow configuration fix; no ignores, fake-version shims, unsupported feature removal or unreviewed GUI-runtime fork. A separate Slint calendar/date API migration (or a corrected upstream framework release), plus the STT logging graph correction and native/live UI qualification, is required before admission can pass. The subsequent reviewed STT metadata and Slint/Jiff source patches preserve the existing interfaces and remove both normal dependency edges. All mandatory admission checks passed before replacement #345 was opened.
Sources: https://rustsec.org/advisories/RUSTSEC-2026-0542.html ; https://rustsec.org/advisories/RUSTSEC-2026-0543.html ; https://docs.rs/crate/i-slint-core/1.19.0/source/Cargo.toml ; https://raw.githubusercontent.com/slint-ui/slint/master/internal/core/date_time.rs ; https://raw.githubusercontent.com/cjpais/transcribe-rs/main/Cargo.toml
Closed by: #345 (master 4e3f53c66f6888c446b70ee2b188b527a3e18f80; complete CI 46151028388 attempt 2 and security 46151028411 passed, verified 2026-11-28).

Candidate review finding (2026-11-28): Jiff's parser overwrites repeated fields, including mixed full/two-digit years, instead of checking Chrono-style consistency. Reject ambiguous or redundant date-field formats explicitly; retain simple Gregorian, ordinal and ISO-week forms, document the narrower dialect and test symmetric/inconsistent inputs. No Suflyor UI/Rust caller uses these calendar helpers. Final source at 6af986e6 resolves this finding by fail-safe rejection, independently approved and qualified by native/live UI at 0f180054. PR #345 is merged and complete post-merge CI passed.

### D-099 Configuration directory retains broad POSIX traversal permissions   Severity: P2   Status: Closed
Evidence: master 1e675d33 `config.rs::config_path` calls create_dir_all, which does not tighten an existing 0755/0777 directory. The owner-only directory helper already exists but is not used here. PR #328 at 2e5495da proposes this caller change without a directory regression; its backup portion is already delivered by #344. No real configuration or secret was inspected. Human #313's paths.rs changes do not include the config caller.
Fix: use the existing private-directory helper through a path-injected config seam; test new and pre-existing broad directories without touching global user paths or file contents. Preserve its best-effort policy and remove local paths from its warning. The directory helper policy is unchanged; graph remediation is recorded separately in D-100/D-101.
Closed by: #345 (master 4e3f53c66f6888c446b70ee2b188b527a3e18f80; complete CI 46151028388 attempt 2 and security 46151028411 passed, verified 2026-11-28).

### D-098 Corrupt configuration backup retains broad source permissions   Severity: P2   Status: Closed
Evidence: master 6f4287b0 `config.rs::preserve_corrupt_config` renames the source without restricting its mode. A pre-existing externally edited 0644/0664 malformed config therefore retains broad mode as a backup; its bytes can include private settings. Source PR #340 at 91f6738b restricts only after publishing the backup and tolerates restriction failure. No real user configuration or secret was inspected.
Fix: restrict the source with the existing permission helper before rename. On restriction failure, retain the original untouched and do not create a wide-mode backup; keep existing nonfatal recovery behavior and generic logging. Cover both broad modes, verbatim preservation and deterministic injected failure with synthetic fixtures. Do not change policy or dependencies.
Closed by: #344 (master 1e675d33; complete post-merge CI passed, verified 2026-11-18).

### D-097 TTS sidecar logs allow broad POSIX read permissions   Severity: P2   Status: Closed
Evidence: master 25b9f15f `overlay-backend/src/tts.rs::sidecar_stderr` opens both engine stderr logs with ordinary create/append options and no explicit mode. PR #335 at d916763d uses `paths::open_private_append`, but that helper only sets the creation mode and does not restrict an existing 0644/0664 file. Source confirms the missing privacy boundary; no private log or credential was read. The bot's fresh-file test does not cover upgrading existing installations.
Fix: open with the existing private append helper, restrict the opened handle on Unix before returning it, propagate permission errors to the existing null-stderr fallback, and cover both log names with synthetic new-file and wide-file append-preservation tests. Preserve dependency locks, deny.toml and Windows behavior.
Closed by: #343 (master 6f4287b0; complete post-merge CI passed, verified 2026-11-17).

### D-096 Floating CI toolchain breaks legacy ONNX DLL staging   Severity: P2   Status: Closed
Evidence: CI run 43705402376 on ac0eb5a6 and run 43706833575 on dd6e25e4 use Rust/Cargo 1.100 and fail in ort-sys 2.0.0-rc.12 build/dynamic_link.rs:42 with Windows error 3. The second run passes the directory-preparation step but still fails: creating target/debug/examples alone does not address the changed layout. Cargo 1.100 places build output under build/<package>/<hash>/out; the published ORT stager derives its destination using a fixed three-ancestor lookup. The official Cargo build-cache reference documents the 1.100 layout change. Native Windows Rust 1.97.1 passes the same product candidate with the old supported layout.
Fix: pin the CI toolchain action to the verified native Windows Rust 1.97.1 release, retaining all tests/security gates. A future toolchain update needs compatible ORT and native artifact-staging support, verified together; remove the unsuccessful directory-preparation workaround.
Closed by: #341 (master 25b9f15f; complete post-merge CI/security pass verified 2026-11-16).

### D-095 Locked dependency graph fails current security acceptance   Severity: P2   Status: Closed
Evidence: base ba45f0ef313dd87580f4c972e3ece53c6702b350 locks libsqlite3-sys 0.38.1, pulldown-cmark 0.13.5 and yanked async-executor 1.14.0. RustSec RUSTSEC-2026-0459 marks bundled SQLite before libsqlite3-sys 0.39.0 affected by crafted database/WAL memory exposure; RUSTSEC-2026-0433 fixes Markdown wikilink exhaustion in 0.13.6 (the application does not enable that wikilink option). After those dependency updates, native cargo-deny on exact 99a73e4979dc5a2bf15f6bfcccd05c54c7c572cb still exits 1 for unmaintained pin-utils (RUSTSEC-2026-0441) through Slint's spin_on build helper. The latter is an archival advisory, not a claimed exploitable vulnerability. No exploit against private user data was attempted.
Fix: pin compatible patched releases, regenerate the application lockfile, and retain the published spin_on executor as a licensed local patch using core::pin::pin! instead of the archived pin-utils macro. Keep deny.toml unchanged and verify native exact-SHA tests, supply-chain checks, independent review and required CI before merge.
Closed by: #341 (master 25b9f15f; complete post-merge CI/security pass verified 2026-11-16).

### D-094 Closing streaming tiles does not cancel their queued or active requests   Severity: **P1**   Status: Candidate
Evidence: the owner reports accumulated questions and a wanted answer waiting after unwanted tiles are closed. Exact f6b6037 native reproduction opens an actual speech-triggered auto tile against a bounded silent HTTP provider, closes it through its real Close button and observes zero tile windows while its streaming HTTP connection remains active after three seconds. The existing backend correctly cancels on receiver loss, but the detached auto/PTT and shared F9/follow-up tasks keep that receiver alive. Only initial Vision and non-streaming +tile requests register task abort handles; most streaming tiles retain tile-id=-1. Auto streaming checks session generation, not tile closure. Close-all and cap eviction consequently miss those requests, and prompt-building callbacks can start work after their tile has closed. The native baseline is retained privately under queue-baseline-f6b6037; failed speech-detection setup and unrelated local health probes are not counted as accepted stream evidence.
Fix: connect every streaming tile to the existing synchronous tile-id/task registry, cancel active/queued work on close and eviction, invalidate pending shared-slot callbacks and propagate auto-tile label closure back to its stream/retry loop. Clear pending auto spawns on close-all and keep independent requests and pulse ownership intact. Verify multiple simultaneous questions with actual GUI closes, provider disconnects, prompt callback races and prompt admission of the remaining question; do not increase concurrency to conceal orphaned work. Admission also ignored who asked: a FIFO semaphore let auto tiles, session names and summaries hold both slots ahead of F9/typed/PTT/Vision. The shared AI queue now admits user requests first, caps background work at one of the two slots, and lets a newer waiting auto-tile question replace an older one that has not started.
Audit 2026-12-24 (`b780a6fd`): original auto-tile (90 replies on Mac) and F9 (90 replies on Windows) paths left 0 active requests, but inline term lookup (`tile_terms.rs`) still spawned untracked tasks without tile cancellation. Candidate fix registers per-tile term tasks in `TILE_TERM_STREAMS`, aborts them on term close, tile close, cap eviction, and close-all, and rejects late registration for closed tiles.
Closed by:

### D-093 Managed Linux service stop bypasses application cleanup   Severity: P2   Status: Open
Evidence: exact 55943c4 native service stop leaves all 18 owned compositor bindings registered after the host exits. The unit has no ExecStop and sends SIGTERM, so normal event-loop teardown never runs. Restarting the host and issuing its actual private IPC quit instead runs application teardown; after bounded settling, the host is inactive, all 18 owned bindings are gone and no capture remains. The intermediate 3-second query still saw nine bindings because cleanup was in progress; the settled readback is zero. D-091's modifier correction is therefore effective on normal Quit but cannot repair a bypassed shutdown path.
Fix: have the managed service request the existing private Quit command and wait for that exact main process to exit before systemd falls back to its normal timeout/termination behavior. Preserve custom configuration identity, unrelated processes and immediate no-host stop behavior. Verify actual systemctl stop/restart and an active recording's durable finalization, not only IPC Quit. Exact f6b6037 native two-cycle managed stop removes owned shortcuts and capture; active recording stop persists session_stop/session_summary and both nonempty WAV files. The approximately 10-second stop has a normal system-journal result, not a timeout kill. Final install/update/autostart/uninstall acceptance remains separate.
Closed by:

### D-092 Session stop permits a late F6 answer after its journal has closed   Severity: P2   Status: Open
Evidence: the exact a07c5ac native session records a real speech-triggered F6 request, then the user stops the session while the slow provider is pending. A late answer tile appears, but no ai_response row reaches that completed session journal. fire_f6_manual_spawn drops the spawned task handle; stop_session aborts only the stored ai_task, increments session_gen and shuts down the journal. runtime::manual_spawn_tile subsequently writes through the closed cloned journal and still emits the tile; its caller updates runtime last-Q&A/cost without a session-generation check. Journal shutdown intentionally rejects later writes, so reopening the journal is not a justified repair. The detached PTT pattern has a related source risk, not a separately demonstrated stopped-session result.
Fix: give independent F3/F6/PTT requests a shared watch cancellation scope per session boundary, drop it on Stop/Start before journal shutdown, and preserve separate requests within an unchanged session. Guard F3/F6 last-Q&A/cost writeback by captured session generation, and mark a canceled PTT tile interrupted rather than permanently busy. Reuse Tokio's installed watch channel without a new dependency or an unbounded Stop wait. Added ready-result/canceled-scope/next-scope and pending-manual-stop regressions; exact 658d03e complete Linux driver exits 0 with 1,197 passed and 11 ignored. Actual f6b6037 delayed F6 Stop/new-session UI regression yields no late tile, old successful response or next-session AI rows. Pending native PTT cancels on Start with interrupted feedback. Earlier exact559 real gateway timely successful response is durably stored before Stop; these different candidates and controlled-provider versus inference evidence remain distinct. Broader concurrency and final integration remain open.
Closed by:

### D-091 Native shortcut teardown changes the registered modifier order   Severity: P3   Status: Open
Evidence: desktop::close reconstructs modifier names as SHIFT, CTRL, ALT, SUPER, but the System PTT chord is registered as SUPER + SHIFT + F9. A real isolated compositor probe binds SUPER + SHIFT + F11, then unbinds SHIFT + SUPER + F11: the binding remains. Unbinding the original spelling removes it. The owned probe is removed and verified absent. Thus cleanup cannot assume equivalent modifier order is accepted by Hyprland's Lua unbind function.
Fix: reconstruct owned teardown chords in the same SUPER-first order used by the actual binding table. Keep foreign-owner filtering and press/release cleanup. Verify clean host shutdown leaves no owned bindings and no probe binding; preserve unrelated shortcuts.
Closed by:

### D-090 Hyprland config reload removes every runtime-installed shortcut   Severity: P2   Status: Open
Evidence: exact native a07c5ac registers its owned compositor bindings at startup only. After the bounded question-size probe calls hyprctl reload, the live compositor has zero Suflyor-owned bindings; physical F1 and held Mic PTT do not dispatch, although the app and its command socket remain alive and startup diagnostics still list registration success. Restarting only the owned app restores bindings and physical Mic PTT reaches real capture/transcription. The first Qwen2.5 Mic replay fails waiting for capture; the second after restart plays into the actual route. Hyprland's native event socket emits configreloaded after configuration application.
Fix: subscribe to the existing compositor event socket and restore only the owned, conflict-checked bindings on a completed config reload, without restarting the app or replacing foreign shortcuts. Keep input/event draining bounded, PTT release delivery and socket shutdown intact, and refresh diagnostics from the new installation result. Verify repeated real reloads, unchanged host PID, physical shortcut/PTT dispatch and preservation of unrelated bindings.
Closed by:

### D-089 Wayland question-window restore accumulates vertical drift   Severity: P3   Status: Open
Evidence: exact native a07c5ac saves the physically dragged question-window position, but repeated opens can settle 7px below it. The compositor rule forces 480x112 while the rendered Slint surface settles at 480x98. A bounded native comparison reproduces saved Y 606→613→620 with the 112px rule; changing only the installed owned question rule to 98px keeps all three subsequent opens exactly at saved [840,620], at 480x98. The original rule is restored after the probe and compositor configuration errors remain empty. The first baseline cycle did not drift, so one open is not sufficient evidence. Private receipt: live-a07c5ac/question-restore-size-probe.json.
Fix: align the Linux question rule with its actual 98px native layout, without changing shared Windows/macOS UI constraints. Retest repeated settled restore and a physical drag on the committed candidate; keep the class-based first-frame capture protection. Initial compositor centering before the delayed native move is a separate observed transition, not established as repaired by this size correction.
Closed by:

### D-088 Wayland compact/full bar changes content without changing its surface size   Severity: P2   Status: Open
Evidence: exact native 03403c5 UI toggles compact_bar=true, but Hyprland and Slint MCP both retain 1280x64; compact controls remain spread across the old width. A direct compositor resize to 680x64 succeeds. Expanding through the real bar callback then clamps the surface to its 720px minimum instead of restoring 1280px, leaving full-bar Settings/control coordinates outside the surface. apply_bar_size only calls Slint set_size, which is not a compositor floating-window resize on this Wayland path.
Fix: use the existing bounded native realization helper to resize and center the actual owned Linux surface and verify its final dimensions. Preserve the Windows/macOS size path, hidden/drop cancellation and compositor-backed geometry. Retest compact/full, cold compact startup and hide/restore against the exact candidate. Native eeca8ad verifies 1280→680→1280 with correct centered positions and unchanged 64px height; compact hide/restore still recreates a 1280px surface because the compositor rule is reapplied. Restore must therefore reapply native dimensions too, preserving the saved position and compact setting. Keep a real available monitor fallback when no focused output is reported. Candidate d5790cb fails the actual Linux host check with E0425 because the reused position validator was private to window_lifecycle; expose it to the sibling host modules and rerun the exact corrected candidate rather than reusing the eeca8ad gate. Exact a07c5ac native check/build and settled UI retest pass full/compact/full, four compact hide/restore cycles and cold compact startup, with native 1280x64 at [320,24] and 680x64 at [620,24]. Four retained Settings remaps preserve exclusion and identity despite recycled addresses. The complete Linux aggregate test result remains b4413d0, not a07c5ac.
Closed by:

### D-087 Native Linux backend gate retains Windows-only installer fixtures   Severity: P2   Status: Open
Evidence: the complete eb8e1df Linux driver passes its named Linux port gate, then local_ai::tests fails five executed cases: four engine-swap fixtures still provide DLLs although the native selector intentionally installs ELF executables/shared objects, and the Whisper Windows asset-selection fixture executes its Windows expectation on Linux. Observed result: 64 passed, five failed, one ignored in that group; aggregate driver exit 101. This is not a demonstrated engine swap or download failure.
Fix: run the same backup/model-preservation, nested/flat layout and duplicate-rejection invariants using each platform's actual executable/library names. Keep Windows fixture coverage and assert the Linux Whisper asset choice separately rather than skipping the test group. Rerun the complete Cargo driver on the corrected candidate. Exact b4413d0 aggregate driver exits 0 with 1,189 passed, zero failed and 11 ignored across 23 Cargo groups, including the complete backend and sidecars. This repairs the platform fixtures without claiming later candidates ran that complete suite.
Closed by:

### D-086 Closed image tiles do not promptly cancel a silent provider stream   Severity: P2   Status: Open
Evidence: the Vision task discards its JoinHandle, assigns no registered tile-id and its close handler only hides/prunes the tile. The backend only observes receiver loss while queueing or sending visible content, not while awaiting headers or reasoning-only chunks. Thus a closed image tile can keep its HTTP request and AI semaphore permit until the 120-second deadline. Native CPU Vision attempts timed out without a useful answer; the exact model-output cause remains unverified because request payload/reasoning frames were not retained. Boot already disables local thinking for the tested configuration, contrary to the imported no-think hypothesis.
Fix: reuse the existing per-tile task registry for Vision and cancel its task on close. Select receiver closure against the active stream future, including header and silent-frame waits; keep timeouts, provider reasoning privacy and other independent tiles unchanged. The independent streaming sink must release only its own in-flight pulse on cancellation/drop as well as completion, so aborting after Start does not strand the bar or decrement another tile's stream. Add a silent-stream cancellation regression and verify actual native close/server retirement. Do not shorten image answers or force a new reasoning policy without evidence.
Closed by:

### D-085 Linux status watcher loss leaves hide availability stale   Severity: P2   Status: Open
Evidence: native/linux/status.rs installs a ksni status item once but does not override its watcher_offline/watcher_online callbacks; the host sets TRAY_AVAILABLE only at initial install. If the shell watcher disappears after the bar is hidden, no command restores the bar and the hide chip remains available. ksni 0.3.5 exposes both callbacks for this lifecycle.
Fix: forward watcher availability through the existing private command channel; clear hide availability and restore a hidden bar on loss, re-enable on return. Keep the status guard teardown bounded and avoid restarting unrelated shell processes for QA.
Closed by:

### D-084 Closing a Wayland tile keeps its strong live-list entry   Severity: P2   Status: Open
Evidence: every affected tile-close path records a native address, hides the Slint surface, then removes entries by resolving that address again. Wayland hide destroys the native surface, so the just-hidden tile can no longer resolve its address and remains in the live Vec. The same order exists in poll/drop, summary retry, F9, PTT, read-aloud, Vision and archive content tiles. New tiles already carry a process-unique sequence before native mapping.
Fix: remove entries by their existing sequence rather than a destroyed OS handle; keep request abort, conversation cleanup and live tile-count refresh. Verify actual close/count/cap behavior in the native UI, including close before first mapping.
Audit 2026-12-24 (`b780a6fd`): source confirms all close paths now remove by `sequence` (`wire_tile_close`); entry stays open pending live Wayland close verification.
Closed by:

### D-083 Linux provider discovery and managed restart retain Windows assumptions   Severity: P2   Status: Open
Evidence: codex_subscription PATH search appends only codex.exe and its cleared environment omits Unix home/session-bus variables required by its configured keyring. Its app-server arguments unconditionally include the Windows sandbox setting. The native worker has codex-cli 0.155.1 but this discovery cannot find it. Linux relaunch spawns a child inside the current systemd control group; an installed service has KillMode=control-group, so parent exit can terminate that child instead of restoring availability. Linux lock-menu opening discards its anchor despite native geometry being implemented.
Fix: select the platform executable name, preserve the bounded Unix desktop environment allowlist and platform-only sandbox option while retaining the existing text-only permission profile. The native signed-out app-server probe succeeds, but Config still gates every Codex endpoint on cfg!(windows), returning an empty route for the Linux provider offered by Settings. Extend only Windows/Linux route eligibility and corresponding executable expectations; macOS stays fail-closed and image input still requires explicit catalog confirmation. Restart the installed owned service through its manager; keep standalone relaunch separate. Reuse the native geometry/reveal path for the lock menu. Verify discovery/security regressions and actual managed restart/menu placement.
Closed by:

### D-082 First-map native identities remain unresolved after an early miss   Severity: P2   Status: Open
Evidence: native ui-mcp 5b3b84e maps real Wayland bar/Settings/tiles, but logs native-handle realization failures and reports stealth unavailable. After a first map miss, view_id stores an unresolved entry; later title candidates cannot take the resolution branch because it requires no existing entry. Its own temporary title can also differ from the original Slint title. Native Settings hide/reopen loses its app_id in Slint 1.17.1 suspend/recreate, so class-only compositor rules cannot cover that reused window. The live stack also incorrectly labels Linux CPU inference as DirectML.
Fix: resolve retries against the retained original title and unclaimed compositor identity; do not mutate titles before a surface maps. Preserve ambiguity rejection and verify live mapped handles, retained Settings, exclusion readback and placement. Describe the actual Linux CPU accelerator in bar and Settings, and seed Help with the actual platform instead of unconditionally selecting macOS hints. Native 2c9f2fc fixes first-map identity and verifies no_screen_share=true on bar/first Settings, but the retained Settings reopen recreates its surface and skips the shared reveal callback, losing exclusion (actual readback false). Native 3b5735f F8 maps a Vision tile with exclusion false: its placement callback tries the native handle only once and gives up before the compositor has mapped it. Use the existing bounded realization retry for tiles too, with the hidden-window guard preserved. Native compositor probing confirms no_screen_share can be applied at first map through a class rule; sentinel parking is intentionally unavailable on Wayland, so delayed exclusion alone still allows an initial unprotected frame. Seed Slint's public persistent XDG application id (the backend attribute hook alone is lost on suspend) and compositor first-map exclusion; each native reveal then applies the current toggle explicitly, including off. The b6980fb live restart keeps class/exclusion on retained Settings but startup still falls back before its bar maps: finite compositor polling observes no surface until 6.05 seconds after manager restart, beyond the old three-tick schedule. Keep Windows/macOS timing unchanged and allow a bounded 10-second Linux realization schedule; stop if the component is hidden or dropped. First-frame exclusion remains compositor-owned, not an optimistic indicator. Exact 9b682a7 repeated hide/restore reproduces a remaining identity failure despite the longer schedule: Hyprland reuses the identical address for the recreated bar, so address-only cache pruning keeps the former winit WindowId's claim and the new window cannot resolve. Retain only weak native-window ownership in each cache identity and discard dead winit owners even when the compositor address is recycled; no strong reference may prevent Wayland hide. A one-cycle dimension check is insufficient: verify repeated remaps and settled saved position. Re-enter native presentation on each Linux Settings show and bar tray restore; Wayland recreates both surfaces. Preserve the hidden bar position across recreation. Native 2c9f2fc builds the QA host but its ui-mcp test target fails because the Windows-only interactive audio fixture imports winit::platform::windows on Linux; gate that Windows fixture to its declared desktop platform. Candidate 63d5358 adds the platform-label regression without importing its subject into the explicit test-module imports; native Linux/macOS reproduce E0425 in the test target. Add the missing import and rerun; this failed candidate is not accepted.
Closed by:

### D-081 Linux installer omits compositor rules and singleton activation   Severity: P2   Status: Open
Evidence: source review of install-linux.sh shows no Hyprland snippet deployment/source, despite D-073 proving the first bar tiles without rules. Russian tiles translate their title to `Тайл` but the tile-specific rule matches only `tile`. The desktop entry directly launches a second process, which exits at the singleton lock instead of restoring the existing hidden bar. Custom XDG_CONFIG_HOME is not recorded in the service, so its IPC identity can differ from the launcher.
Fix: install the checked rules/icon/native launch wrapper, source only the task-owned rules from the existing user Hyprland config, persist the same config identity for service and launcher, and activate the existing process before starting a new service. Keep uninstall limited to owned files/block and preserve configuration/models. Verify native install, mapped geometry, second launch, autostart and uninstall. Native installer lifecycle at 3b5735f passes install/start/second launch and autostart enable, but `systemctl disable` removes the linked unit for custom XDG_CONFIG_HOME; the process remains active with empty FragmentPath and cannot subsequently restart from the launcher. Re-link the exact unit after disabling autostart, preserving disabled boot state. The tested shared target directory contains all binaries; no missing shared library is established by current ldd output.
Closed by:

### D-080 Native self-capture retains black exclusion rectangles   Severity: P2   Status: Open
Evidence: actual Hyprland 0.56.2 grim before/after captures of a disposable native window show `no_screen_share=1` replaces window contents with a black rectangle, including when all opacity properties are zero. Thus setting opacity alone cannot remove Suflyor rectangles from its own OCR/Vision image while exclusion is enabled. Captures were inspected; this is compositor behavior, not transparent desktop recovery.
Fix: while own surfaces are fully transparent, temporarily suspend their exclusion for the owned screenshot, then restore exclusion before restoring saved opacity. Keep external capture content protected and describe black-rectangle behavior accurately. Verify actual screenshot pixels and failure/cancel restoration.
Closed by:

### D-079 Hyprland Lua shortcut ownership is lost on application restart   Severity: P2   Status: Open
Evidence: native Hyprland 0.56.2 probe registers a described Lua bind and reads `dispatcher=__lua`, `arg=13`, with the description preserved. The adapter instead recognizes ownership by searching `arg` for the command, so after a restart it treats its own keys as foreign conflicts. Action commands also stop the drain after one datagram, delaying rapid PTT release. Source review found temporary identity titles left visible after compositor resolution.
Fix: mark bindings with a stable per-config description, compare that description and remove only owned bindings on teardown. Windows native 700ce89 tray_guard catches the IPC hide path bypassing the guarded explicit bar callback; route that command through the existing callback, retaining the guard assertion. Continue the bounded input drain for action commands, and restore original titles after identity resolves. Verify real relaunch and PTT press/release. Reviewer's claim that opacity_inactive and opacity_fullscreen do not exist was refuted by actual getprop values; preserve all three opacity values.
Closed by:

### D-078 Linux system capture cannot resolve an input offered by Settings   Severity: P2   Status: Open
Evidence: Linux Settings intentionally offers output sinks plus capture inputs, matching the shared backend contract. `audio_linux::resolve(System, selected)` enumerates only sinks, so selecting an input or headset mix fails as unavailable despite appearing selectable. Source-confirmed during full-port review; live pinned-input regression remains required.
Fix: resolve a pinned system choice against sink names first and then input sources without silently falling back to a default. Preserve ambiguity rejection and route identity. Exercise a real PipeWire input choice and cancellation. Native 3633059 managed GigaAM/speech test passes for both streams and recorded WAVs, but a 500 ms pinned-input probe returns empty PCM because finite duration starts before PipeWire opens the stream. Start finite recording time at first PCM, bound startup separately, and preserve immediate stop cancellation; retain the failing live assertion.
Closed by:

### D-077 Linux ONNX runtime aborts before main on a virtual CPU without AVX   Severity: P2   Status: Open
Evidence: native candidate 697ceeb builds, but the backend test driver exits 101 with SIGILL before any test starts. The core identifies protobuf static initialization inside the linked ONNX runtime; disassembly shows `vxorps` at the faulting instruction. The dedicated VM exposes x86-64-v2-AES without AVX, while its physical Intel N150 supports AVX/AVX2. This is a native runtime requirement, not a failing asset-picker assertion or memory exhaustion.
Fix: expose the physical worker's supported x86-64-v3 CPU baseline to the dedicated test VM, verify the same executable starts and completes through Cargo, and enforce/document the runtime CPU requirement for Linux installation. Verification: the same 697ceeb Cargo driver now exits 0: nine asset-picker, one installer rejection, 12 audio/session, one console guard, 21 Piper and 74 Tera tests pass (118 total, two live audio tests ignored). Real inference and playback are separate acceptance paths. Keep unsupported hardware from silently appearing supported. No owner desktop configuration changes.
Closed by:

### D-076 In-flight Linux native adapters need lifecycle and compositor correctness fixes   Severity: P3   Status: Open
Evidence: source review of the development candidates finds interactive slurp running synchronously on the Slint thread, a fresh generated title on every native identity miss, incorrect `dispatch setprop` spelling, IPC paths depending on migrating data roots, no PTT release action, and CPAL render-start failures reaching a completion callback without a failure outcome. The first native Linux compile also rejects an ambiguous window-geometry error type at 210cb31. A reviewer claim that Hyprland 0.56.2 lacks Lua/eval was refuted by actual installed-worker `hyprctl eval` bind/unbind success; no downgrade to obsolete syntax is warranted. The short-lived-thread PDEATHSIG concern applies to persistent local AI servers, not finite audio children owned until capture returns.
Fix: keep a stable mapped compositor identity, use the installed CLI contract, resolve IPC from stable config identity, dispatch capture asynchronously, own press/release actions, propagate actual playback failures and keep persistent process ownership on a long-lived spawn thread. Source audit also found Windows-only gates disconnecting Linux setup/audio/local-model/Strata/update settings; extend the relevant modules and all their helpers together. Native macOS and CI 39620875878 at 700ce89 reproduce E0425 after a cleanup incorrectly narrows whisper_cublas_version_of to Windows/test even though the cfg!-based macOS picker also compiles its fallback call. Match the helper cfg to its actual non-Linux caller and rerun the native gate. Native CI at ccf521a stops on formatting before compilation; apply native rustfmt and rerun, rather than counting that as a platform compile failure. Validate with exact candidate builds and real compositor/audio consumers; these are development candidates, not deployed full-port acceptance.
Closed by:

### D-075 macOS window guard assumes macOS-only spelling for a shared non-Windows branch   Severity: P3   Status: Open
Evidence: PR #307 CI 39572451692 macOS job fails at native_macos_window_guard.rs:78. At 6569979, CI 39611578690 compiles/runs Windows tests, then two macos_settings_guard assertions still demand Windows-only setup and pre-Linux STT cfg spelling. The macOS job was cancelled after the Windows failure, not proven failed in compilation. Native ce89dee later reaches macos_app_packaging_guard and finds the same stale Windows-only cfg assertion for the updater; update the expected shared Windows/Linux scope while retaining macOS exclusion. Native 7fc843c then reaches macos_global_hotkeys_guard, whose receiver assertion still points to the old inline host location; assert the host-to-next_event-to-platform-receiver chain rather than remove polling coverage. The production lock-menu scale branch was correctly extended to all non-Windows targets, but the source-shape guard still requires the former macOS-only cfg text. CI 39626169441 later fails native_macos_status_guard because its global source count includes the new Linux status installation (two source calls, but only one per compiled platform). Scope the single-macOS-install assertion to the cfg-gated macOS owner block and retain event-loop/drop ordering. The native AppKit, placement and scaling assertions remain relevant and must stay.
Fix: align only the cfg spelling assertion with the shared non-Windows branch; retain the actual macOS bridge and geometry invariants and rerun native guards.
Closed by:

### D-074 Linux test driver rebuilds unrelated demonstration binaries   Severity: P3   Status: Open
Evidence: Linux drivers at 2bd39ad and 0eb2a9e were interrupted while Cargo built additional large binary targets. A minimal reproduction on the same Cargo 1.98.1 worker confirms that `cargo test --lib --bin overlay-host --test linux_platform` and `cargo rustc --test linux_platform` still build unrelated binaries for integration tests. Serialization alone does not restrict that target set.
Fix: put the three non-product binaries behind a default-enabled `demo-binaries` feature, preserving normal developer/Windows behavior. Disable package defaults only in the Linux driver and explicitly select library, overlay-host and linux_platform tests. Keep one build job for tests and run the relevant backend capability, installer and update regressions. Require a complete exact-SHA driver exit, not direct executable results.
Verification: candidate 68ed25134c11f4b57ac9f0242f64a75c963b3e1b, tree 99f2a9e50994230b4e694e9854675a7079077ddf: complete scoped Linux driver exit 0, 236 passed / three ignored across six groups; Windows targeted gate exit 0, 1,109 passed / five ignored across 23 groups. Default-enabled demo gating preserves ordinary builds; a native negative fixture verifies the target-selection cause. Remains open until integration.
Closed by:

### D-073 First Wayland runtime tiles the bar and probes unsupported startup capture   Severity: P3   Status: Open
Evidence: exact 143a21ce5fd9f9b736833c19041a3074f04c5a79 builds and starts as a native Wayland client (`xwayland=false`). Hyprland reports the bar tiled at 1896x1030 instead of its preferred 1280x64; opening Settings splits it to 941x1030. The Windows off-screen capture-overlay precreation maps an unnecessary 1920x1080 surface, and automatic system-audio startup logs an unsupported capture error.
Fix: give Linux windows a stable application identity and disable compositor tiling through winit's fixed-size window contract; skip Windows/macOS capture precreation and startup audio probing on Linux. Rebuild and inspect actual native windows before claiming acceptance.
Closed by:

### D-072 Linux backend has missing platform return branches   Severity: P3   Status: Open
Evidence: fresh `cargo check --manifest-path overlay-backend/Cargo.toml` on omarchy-test at 8c70b6d193b3a4c84e8e20a8cc56b0681f60618c exits 101 with four errors: platform_capability, detect_gpu, detected_hardware_model_profile and pick_llama lack non-Windows/non-macOS return paths. This reproduces Claude's earlier scoped probe; Linux is not yet a supported product target.
Fix: add explicit unsupported capability/installer results and conservative unknown hardware fallbacks, retaining existing Windows/macOS behavior. Verify the backend on Linux and Windows against the exact candidate.
Closed by:

### D-071 New TLS trust-anchor advisories block the post-release checks   Severity: P2   Status: Closed
Evidence: security run 39500531432 rejects slint-experiment webpki-root-certs 1.0.7 (RUSTSEC-2026-0383) and suflyor-tts rustls-webpki 0.103.15 / webpki-roots 1.0.8 (RUSTSEC-2026-0382/0381). These advisories appeared after the stable release gate. No attack or runtime compromise was observed.
Fix: update only those locked packages to webpki-root-certs 1.0.10, rustls-webpki 0.103.16 and webpki-roots 1.0.10. The remaining webpki-roots 0.26.11 is a compatibility shim whose entire implementation re-exports `parent::TLS_SERVER_ROOTS` from patched v1, not an old certificate store. Except only that shim: the installed cargo-deny does not support consumer-scoped advisory exceptions, so pair the documented advisory exception with explicit bans on all webpki-roots versions except 0.26.11 and >=1.0.10. An affected v1 store or pre-shim 0.26 release must still fail. Exercise both allowed versions and both rejected intervals with real cargo-deny fixtures. Verify the native targeted gate and exact-candidate security jobs. Published v0.38.1 assets are not silently replaced by a source fix.
Closed by: PR #304, merge 457c92b135a8a33e1c250c9b43f3dc6e2dc9fe1a; exact candidate 272f395ce048feba0bf01f2d584d32d3441c2ace passed the Windows native targeted gate (exit 0), CI 39505366383 (Windows/macOS) and security 39505366378 (all three crates). Real registry fixtures accepted 0.26.11/1.0.10 and rejected 0.26.10/1.0.9.

### D-070 Release documentation workflow opens reviews for an unchanged README   Severity: P3   Status: Closed
Evidence: run 39441520345 on v0.38.1 reports `nothing to commit, working tree clean` but pushes an identical automation branch and opens #301 after PR creation is denied. `if (git diff --quiet ...)` tests empty stdout rather than the native exit code in PowerShell. Earlier #197, #257 and #292 are the same fallback review family. The current README already names v0.38.1.
Fix: interpret exit 0 as no change, 1 as a diff and any other exit as failure; test the actual workflow block. Keep workflow permissions explicit and repair the repository PR-creation setting without broadening default token permissions. Re-run the live no-change consumer before closing superseded review issues.
Closed by: PR #304, merge 457c92b135a8a33e1c250c9b43f3dc6e2dc9fe1a. Live master workflow 39513282128 passed all three guard fixtures, preserved the already-current v0.38.1 README and stopped before branch/commit/PR/issue mutations. Superseded issues #301, #292, #257 and #197 closed after that replay. README local-AI and CONTRIBUTING gate/MCP/release facts were corrected; SECURITY was reviewed without a factual change. Showcase images remain illustrative, not exact-v0.38.1 acceptance evidence; current native captures are recorded in docs/release-evidence-v0.38.1/README.md.

### D-069 Stable CI rejects late initialization in local-engine switch   Severity: P3   Status: Closed
Evidence: full GitHub Windows run 39428900019 at d5968aa fails Clippy 1.99 `needless_late_init` at settings_local_ai.rs:2561. Both branches assign the final status message.
Fix: bind the message to the existing if-expression without changing branch effects or copy. Verify full CI and the native worker on the final candidate.
Verified: final candidate 77708af4caf3ba7d4413097c4221cf5075de4557 passes the full native Windows/macOS gates and full GitHub run 39431248172.
Closed by: #300, stable v0.38.1, merge 84249fdcb967ec6415a0d62863b71dff880d2763.

### D-068 Full bar geometry test uses obsolete Russian control labels   Severity: P3   Status: Closed
Evidence: Windows geometry replay at dfca6f2 no longer reaches the old memory overflow; it fails finding `Скриншот в vision`. Current bundled PO translates `Screenshot to vision` as `Скриншот области → ответ AI`.
The next replay at e0240d4 also exposed the obsolete expand label `Развернуть бар`; the bundled label is `Развернуть панель`. All English/Russian fixture labels were compared with the current PO.
Fix: match the current bundled accessibility labels in the regression fixture; retain every geometry assertion unchanged.
Verified: final candidate 77708af4caf3ba7d4413097c4221cf5075de4557 passes the full native Windows/macOS gates and full GitHub run 39431248172.
Closed by: #300, stable v0.38.1, merge 84249fdcb967ec6415a0d62863b71dff880d2763.

### D-067 Cancelled macOS push-to-talk still starts native capture   Severity: P2   Status: Closed
Evidence: physical macOS full gate at dfca6f2 hangs in `record_source_until_stop_supported_shape` with stop already true. Native process sample traces `record_source_until_stop` into `mic_capture_start` and the permission/start path before cancellation is inspected. The source unconditionally opens microphone/system capture before its stop loop.
Fix: return an empty recording before native startup when stop is already set. Strengthen the existing supported-shape test to assert this for both sources. No permission reset or grant is needed.
Verified: final candidate 77708af4caf3ba7d4413097c4221cf5075de4557 passes the full native Windows/macOS gates and full GitHub run 39431248172.
Closed by: #300, stable v0.38.1, merge 84249fdcb967ec6415a0d62863b71dff880d2763.

### D-066 Windows-only Strata setup constant fails macOS full Clippy   Severity: P2   Status: Closed
Evidence: exact candidate 21f06cb8f2954f1c131df95f9aef6c456935e866, physical macOS full gate exits 101: `STRATA_FAMILY` is never used. Its only consumer is the Windows-only `run_setup`.
Fix: compile the constant only on Windows, matching its consumer. Verify full macOS and Windows gates on the final candidate.
Verified: final candidate 77708af4caf3ba7d4413097c4221cf5075de4557 passes the full native Windows/macOS gates and full GitHub run 39431248172.
Closed by: #300, stable v0.38.1, merge 84249fdcb967ec6415a0d62863b71dff880d2763.

### D-065 Memory telemetry overflows the fixed-height full bar footer   Severity: P2   Status: Closed
Evidence: prior Windows full-suite failure in overlay_bar_geometry::open_tile_controls_stay_inside_1280_in_english_and_russian: app memory y=56,height=12 exceeds the64px window. Current overlay_bar.slint places model and memory readouts in a two-line VerticalLayout; action row,padding and spacing leave only14px of footer height. Stable candidate 21f06cb full-suite replay reproduced this exact failure. Final EN/RU regression passes without weakened assertions; native idle bar captures inspected. Memory-visible permutations are headless, not real Windows telemetry.
Fix: keep model and memory on one horizontal footer line without changing native1280x64/680x64 window sizes or weakening geometry expectations. Verify the existing EN/RU memory permutations and native bar presentation.
Verified: final candidate 77708af4caf3ba7d4413097c4221cf5075de4557 passes the full native Windows/macOS gates and full GitHub run 39431248172.
Closed by: #300, stable v0.38.1, merge 84249fdcb967ec6415a0d62863b71dff880d2763.

### D-064 Strata Vision download/activation copy omits prerequisites and conflates cancellation   Severity: P3   Status: Closed
Evidence: candidate d91dae4, the downloaded status asks to enable F8 while its button is disabled when Strata is not the active local text model. The activation-cancel result shares the download-cancel wording and asks to download again. Confirmed by source review; successful real activation remains unverified.
Verified: candidate 91a2fbf shows the text-route prerequisite in EN/RU downloaded captions; native cancellation during activation reports activation cancellation and preserves F8. Selected native gate passed. Real image inference remains an explicit experimental limitation, not implied by this copy repair.
Closed by: #298, published v0.38.1-rc.15, merge b041f6462ba99f3785e9a2b4c4a0818fa49232ec.

### D-063 Deferred native presentation can re-show a retained window closed before reveal
UNVERIFIED IMPORTED HYPOTHESIS. Status: Open
Evidence: Settings now retains its instance after close; present_window_stealth_aware_at defers native decoration/reveal without testing Slint visibility. set_skip_taskbar can call SW_SHOWNOACTIVATE. Tile native setup has the same delayed visibility gap. Settings close omits the existing force_hide fallback used by tile close.
Scenario: an early close can leave a native frame after the Slint content is hidden; multi-monitor compositor residue is reported by the owner. The exact owner ghost has not been reproduced on the single-monitor software-rendered worker. Fast-empty auto-tile baseline did fully remove the placeholder.
Applied by #295: hidden-window guards,Settings native force-hide and recovery of an early-cancelled parked reveal. Native Settings close/reopen and download-state regression pass. Exact multi-monitor compositor symptom and the before33ms sequence remain unverified; this hypothesis stays open.
Closed by:

### D-062 Buffered Responses answers are discarded as empty and close auto tiles   Severity: **P1**   Status: Closed
Evidence: native Windows c39142d QA binary, loopback Responses SSE sends response.created and response.completed containing output text, without delta events. Log records reason=stop deltas=0; the placeholder appears then disappears. The completed response contains a synthetic non-empty answer.
Scenario: a bridge buffers successful Responses output; delta-streamed refusal text remains visible while successful buffered answers disappear. This reproduces the owner symptom with a fixture, not a trace of the owner endpoint.
Verified: native EN/RU buffered and normal streamed answers at564d9a739709b579875abd757e373eea7383334d remain during10s observation and render exactly once; explicit close removes them. Empty response leaves count0. Backend gate passes completed-only,streamed,empty and incomplete fixtures. Owner endpoint wire trace remains unverified.
Closed by: #295, published v0.38.1-rc.14, merge92438f4eb9bc7e0957dc5128706a0df729009de0.

### D-061 OpenAI provider block overlaps the download card after text wrapping   Severity: **P1**   Status: Closed
Evidence: native Windows MCP at the rc.13 source tree, RU 720x600: OpenAI conditional VerticalLayout y144/h296, test button y431/h32, next card y448. The next card overlaps the button by15px.
Scenario: AI providers with OpenAI selected; its reasoning help wraps to three lines but the conditional group reports a shorter preferred height.
Verified: existing WrapBlock restores8px separation in native EN/RU720px captures; selected native gate includes the passing720/600/480px regression.
Closed by: #295, published v0.38.1-rc.14, merge92438f4eb9bc7e0957dc5128706a0df729009de0.

### D-056 Closing Settings disconnects an active local-model download from its UI   Severity: **P1**   Status: Closed
Evidence: at 3b00939d3927e9baa58d58e42b5453e63f7dec21, `settings_controller.rs` removes the Settings instance in `on_close_clicked`; local-AI progress/completion callbacks hold only that instance's weak handle.
Scenario: start the built-in download, close Settings, then reopen it. The transfer continues but progress and Cancel disappear; the new window presents idle download actions.
Demonstrated on the Windows worker: the first Settings handle showed Gemma 298 / 6405 MB and Cancel; after close/reopen the handle changed and Download model returned while the original curl process remained active. Private captures are retained outside Git.
Fix: PR #294 retains the hidden Settings instance and preserves active local-model job status, progress and Cancel state. Idle reopen clears completed transient results. `settings_reset_guard.rs::settings_close_preserves_the_window_and_active_download_state` covers the retained instance and conditional reset in source.
Acceptance: exact-candidate live close/reopen/cancel, resumed full download and idle-reset results are not recorded in this entry. The rc.13 retest checklist states expected behavior, not a completed run; D-063 records later close/reopen and download-state regression success without those complete results.
Closed by: PR #294, merge b3211e39770960152f5a75e561e28162aab5ed3c.

### D-057 Download-only completion rewrites an inherited local Vision route   Severity: P1   Status: Open
Evidence: `apply_download_result` at a5abc4a replaces local answer URL/model; `Config::vision_endpoint` inherits those fields for local Vision when specific fields are blank.
Scenario: cloud answers plus an external local Vision route silently switch screenshots to the managed server after an asset-only download, although that server was not started.
Fix proposed: discover downloaded models from disk; preserve saved endpoints/model choices until explicit successful activation. Regression compares the resolved Vision endpoint before and after application.
Audit 2026-12-24 (`b780a6fd`): root cause fixed in source (`local_ai.rs` + `settings_local_ai.rs`, download-only preserves providers; regression test passed). Full live run with real model weights remains separate.
Closed by:

### D-058 Cloud boot may load downloaded weights through automatic engine maintenance   Severity: P1   Status: Open
Evidence: the boot engine-update condition at a5abc4a checks deep lock, Strata and throttle, but not the active answer provider; an update verifies its engine by launching installed weights.
Scenario: downloading ahead of time while using cloud answers can cause a later boot update to load a local model without Use.
Fix proposed: run model-loading boot maintenance only for the active managed llama.cpp answer route.
Audit 2026-12-24 (`b780a6fd`): root cause fixed in source (`overlay_host_windows.rs` requires local provider + managed endpoint; `macos_settings_guard` passes). Full live run with real weights remains separate.
Closed by:

### D-059 CPU-first partial releases can displace complete accelerated builds   Severity: P2   Status: Open
Evidence: release discovery accepts the first release for which the GPU picker can fall back to CPU; equal build tags suppress a later update after accelerated assets finish uploading.
Scenario: the newest release has only Windows CPU assets while the preceding release has the complete matching CUDA or Vulkan bundle.
Fix proposed: prefer a complete hardware-matching release before CPU fallback; keep fallback when none of the recent releases supports that GPU. Offline fixtures cover NVIDIA, Vulkan and CPU.
Closed by:

### D-060 Cloud download-card Use selects a saved endpoint instead of activating its model   Severity: P1   Status: Open
Evidence: the new footer at a5abc4a invokes only provider selection, unlike the existing built-in activation callback. Switching the provider before async activation can also replace cloud answers when activation fails.
Scenario: a saved external local endpoint wins over the downloaded model; Now answering stays stale. A ready fallback may otherwise be mistaken for success of the requested model.
Fix proposed: every card Use action invokes built-in activation; switch cloud answers only after the requested choice succeeds. Existing local fallback must persist the model actually serving.
Audit 2026-12-24 (`b780a6fd`): root cause fixed in source (`settings_catalogue.rs` + `settings_local_ai.rs` activate the selected model index and switch only after confirmed start). Full live run with real weights remains separate.
Closed by:

### D-001 Secret redaction of diagnostics and log exports is bypassed by case and delimiters   Severity: **P1**   Status: Closed
Evidence: slint-experiment/src/bin/overlay_host/diagnostics.rs:150 - `if rest.starts_with("Bearer ") {`
Scenario: a log line holding `authorization: bearer <token>`, `Bearer<tab><token>`, `Bearer  <token>` (two spaces), `Bearer: <token>`, an `x-api-key: <value>` header, or an `xai-` or `nvapi-` key is copied into the "Copy report" clipboard text and the "Collect logs" export with the credential intact.
Found by: review of the 14 open Sentinel pull requests at 8a38bac; confirmed by seven failing tests in the Windows CI job at 530881781c552a569444df4e854a21300281e230 (121 passed, 7 failed).
Fix plan: match the label in any ASCII case after any run of spaces, tabs, `:`, `=` or quotes; add the header and the two prefixes; keep a word boundary so the app's own `ai_bearer ...` log lines stay readable.
Closed by: #221, merged through #239, master f2122d087e43ddeaea3f5df78d846ce73d883780

### D-002 Private files are created readable by every local user on macOS and Linux   Severity: **P2**   Status: Closed
Evidence: overlay-backend/src/config.rs:1651 - `std::fs::write(path, bytes).context("write export")?;` (also the server-settings export at :1796, `config.json.bak` at :1611, the session journal at journal/writer.rs:77-81, the Hermes `.env` at hermes_install.rs:96)
Scenario: with the default umask, a full settings export (API keys and bearers), the config backup, every session journal (transcripts, prompts, answers) and the Hermes `.env` (bridge token) get mode 0644, and the sessions directory 0755. Windows is not affected: access there follows the profile directory ACL.
Found by: review of the 8 open Sentinel permission pull requests at 8a38bac; confirmed by four failing tests in the macOS CI job at 719f80c86753b6135ffe71cf6794a6e4f894b25e (modes 0644 and 0755 observed).
Fix plan: one set of helpers that creates such files 0600 and the directory 0700 on Unix.
Closed by: #223, merged through #239, master f2122d087e43ddeaea3f5df78d846ce73d883780

### D-003 cargo-deny fails on every code change: wasapi 0.23 has an unsound advisory   Severity: **P2**   Status: Closed
Evidence: overlay-backend/Cargo.toml:72 - `wasapi = "0.23"` (also suflyor-tts/Cargo.toml:30 and suflyor-teratts/Cargo.toml:30, and three committed lockfiles)
Scenario: RUSTSEC-2026-0332 (`WaveFormat::parse` reads past the end of a `WAVEFORMATEX`, fixed in 0.25.0) makes the `cargo-deny` jobs fail for overlay-backend and suflyor-tts on any pull request that is not docs-only. No call to `WaveFormat::parse` exists in this repository, so the unsound function is not reached by project code; the damage is a red security check that hides real results. Open pull request #219 silences it by adding the advisory to the ignore list.
Found by: the first run of the security workflow on pull request #221; confirmed in the job log and against the advisory text.
Fix plan: bump the three manifests and the three lockfiles to 0.25.0, whose dependency requirements are identical.
Closed by: #222, merged through #239, master f2122d087e43ddeaea3f5df78d846ce73d883780

### D-004 The Hermes `config.yaml` that receives a generated API key is written with default permissions   Severity: P2   Status: Open
Evidence: overlay-backend/src/hermes_install.rs:145 - `std::fs::write(&cfg_path, text).map_err(|e| format!("запись config.yaml: {e}"))?;`
Scenario: `ensure_api_server` generates an API server key and writes it into the Hermes `config.yaml`; on macOS and Linux a newly created file is 0644. Same class as D-002, not covered by pull request #223 because the file belongs to Hermes and may already exist with a mode its owner chose.
Found by: reading the code next to the `.env` fix at 8a38bac. Not demonstrated by a test.
Fix plan: decide with the owner whether Suflyor should tighten a file that Hermes owns; if yes, reuse the helper from D-002.
Closed by:

### D-005 Two shipped crates are never compiled or dependency-checked for Windows in CI   Severity: P2   Status: Candidate
Evidence: .github/workflows/ci.yml - the `rust` job names only `overlay-backend`, `slint-experiment` and `suflyor-tts`; .github/workflows/security.yml - `crate: [overlay-backend, slint-experiment, suflyor-tts]`. On 2026-12-24 (`b780a6fd`), `cargo deny` on macOS also returned exit 1 on `suflyor-teratts/Cargo.lock` due to yanked `serde`/`serde_core`/`serde_derive` 1.0.229.
Scenario: `suflyor-teratts` (a sidecar the installer ships, 4658 lines, uses wasapi on Windows) and `suflyor-wsola` were built and tested only by the macOS job, where the Windows-only code is compiled out. A change that breaks the Windows build of the sidecar, or a yanked/advisory dependency in its lockfile, reaches a release unnoticed.
Found by: reading the workflows at 8a38bac; confirmed by 2026-12-24 `cargo deny` run on macOS.
Fix plan: added `suflyor-teratts` and `suflyor-wsola` to `ci.yml` Windows `rust` job (fmt, full-mode clippy, locked tests), `security.yml` `cargo-deny` matrix, and `.github/dependabot.yml`; updated `ci.yml` `gate` to require `validate`, `rust`, `linux`, and `macos`; updating `suflyor-teratts/Cargo.lock` off yanked serde 1.0.229.
Closed by:

### D-006 The packaging workflow names its artifact after an old version   Severity: P3   Status: Closed
Evidence: .github/workflows/package-windows.yml:45 - `name: suflyor-v0.38.0-windows-${{ github.sha }}`
Scenario: the version in `slint-experiment/Cargo.toml` is 0.38.1-rc.3; an installer built today is uploaded under a 0.38.0 name.
Found by: reading the workflows at 8a38bac.
Fix plan: read the version from `Cargo.toml` in the workflow.
Fix proposed: pull request #232 (commit 041bb97): the workflow reads the version from `slint-experiment/Cargo.toml`. The workflow is manual and was not dispatched.
Closed by: #232, merged through #239, master f2122d087e43ddeaea3f5df78d846ce73d883780

### D-007 A test of `append_bookmark` tests a copy of the code, and the function has no caller   Severity: P3   Status: Closed
Evidence: overlay-backend/src/journal/tests.rs:1043 - `fn append_bookmark_creates_file_with_header_then_appends_entries() {` (its body re-implements the append logic inline and never calls `append_bookmark`)
Scenario: the test stays green whatever happens to the function. The function itself has had no caller since the bookmark chip was removed.
Found by: the dead-code scan and a read of the test at 8a38bac.
Fix plan: remove the function and the stand-in test.
Closed by: #225, merged through #239, master f2122d087e43ddeaea3f5df78d846ce73d883780

### D-008 A tray right click can be dropped forever after one menu fails to report completion
UNVERIFIED IMPORTED HYPOTHESIS. Status: Open
Evidence: slint-experiment/src/tray.rs:180 - `static TRAY_MENU_REQUEST_PENDING: AtomicBool = AtomicBool::new(false);` (set by the first context event, cleared only by `return_focus()` or `hide_icon()`)
Scenario: the styled menu is dismissed only after it gained focus and lost it, on Escape, or on an action. If it is shown but never receives focus, nothing clears the flag and every later right click is ignored until restart. This matches task T6 ("right-clicking the tray icon can produce no menu").
What would confirm it: on the affected installation, the log line `tray menu shown` followed by right clicks that produce no further `tray menu` line.
Found by: reading the code for task T6 at 8a38bac. Not reproduced on windows-worker on 2026-10-09: with the tray callback messages injected as Explorer sends them (twin events, a second click with the menu still open, five more clicks), the build of master plus the wasapi bump (2d55575) and the build with the change (8cf4904) both opened seven menus for seven clicks. The stuck state needs a menu that never receives focus, which did not happen there.
Fix plan: tell the twin events of one click apart by time instead of a completion flag.
Status note 2026-10-10: the change of #227 is on master through #239. The entry stays open: the reported stuck state was never reproduced, so the fix is not confirmed.
Closed by: (open; change proposed in pull request #227)

### D-009 A secret stored under a JSON key is not redacted unless it carries a known prefix
UNVERIFIED IMPORTED HYPOTHESIS. Status: Open
Evidence: slint-experiment/src/bin/overlay_host/diagnostics.rs:146 - `pub(crate) fn redact_secrets(s: &str) -> String {` (matches `Bearer`, `gsk_` and `sk-` only)
Scenario: if any log line ever contains serialized configuration such as `"ai_bearer":"<value>"` with a token that does not start with `sk-` or `gsk_`, the value passes through. Pull request #221 does not change this: it leaves labels inside identifiers alone on purpose.
What would confirm it: a log line produced by the app that contains a config key with its value.
Found by: design of the fix for D-001. No such log line was found by grep of the log calls.
Fix plan: none until confirmed.
Closed by:

### D-010 `cargo fmt --check` never reads the host modules   Severity: P3   Status: Open
Evidence: slint-experiment/src/bin/overlay_host.rs:19 - `include!("overlay_host_windows.rs");`
Scenario: rustfmt follows `mod` declarations but not `include!`. `overlay_host_windows.rs` and the 40 files under `src/bin/overlay_host/` (28134 lines, most of the host) are declared inside the included file, so the format check of the required CI job passes whatever their layout is. Formatting drift there is never reported.
Found by: preparing changes in `diagnostics.rs` at 8a38bac; confirmed on windows-worker at 2d55575248c5ea1c7e3008554325b98edbf13002: `cargo fmt --manifest-path slint-experiment\Cargo.toml --all -- --check -v` exits 0 and lists 155 files, among them `src\bin\overlay_host.rs` and none under `src\bin\overlay_host\`.
Fix plan: pass those files to rustfmt explicitly in the gate, or replace the include with a module declaration. The first run will report existing drift, so it needs its own formatting-only pull request.
Measured on windows-worker at 0e16f620ce433f5c4e0c04b4e37a33715b2f1900 on 2026-10-10: `rustfmt --edition 2021 --check` on each of the 41 files reports that 17 would change (list in the campaign evidence, `d010-files.txt`).
Note 2026-12-24: D-032 is a duplicate of this entry and is consolidated here.
Closed by:

### D-011 The sherpa-onnx patch bump does not compile   Severity: P3   Status: Open
Evidence: pull request #199 (dependabot, sherpa-onnx 1.13.5 to 1.13.8), Windows CI job - `error[E0063]: missing field window_shift_ratio in initializer of sherpa_onnx::OfflineSpeakerSegmentationPyannoteModelConfig` and `missing field compute_confidence in initializer of sherpa_onnx::FastClusteringConfig`
Scenario: the dependency cannot be updated without a code change in the diarization setup of `suflyor-tts`; the automated pull request stays red.
Found by: the dependabot report at 8a38bac.
Fix plan: add the two fields with their upstream defaults in a pull request that also carries the bump, then listen to read-aloud and run a diarization.
Closed by:

### D-012 Three tests are compiled out on every platform that CI runs   Severity: P3   Status: Open
Evidence: overlay-backend/src/stt.rs:1618 - `#[cfg(not(any(windows, target_os = "macos")))]` on `gigaam_shim_load_unsupported_off_windows`, and the same attribute on `validate_gigaam_dir_unsupported_off_windows` and `configure_gigaam_accelerator_honest_noop_off_windows`
Scenario: CI tests on Windows and macOS only. These three tests never run, so the "unsupported platform" fallbacks they describe are untested in practice.
Found by: a script count of test attributes at 8a38bac (1241 test functions; the 21 Windows-only, 9 macOS-only and 3 Unix-only ones do have a job that runs them).
Fix plan: decide whether the off-platform fallbacks are still wanted (Linux is not a product target); if not, remove them with their tests.
Closed by:

### D-013 The targeted gate cannot run backend tests on the Windows worker   Severity: P2   Status: Closed
Evidence: scripts/git-gate-native.ps1:178 - `& $cargo test --manifest-path $manifest` (no step stages `DirectML.dll`; scripts/ci.ps1:102-113 has the step "stage DirectML for backend tests")
Scenario: on Winbrat (Windows 10 Enterprise LTSC, build 17763) the system `DirectML.dll` is version 10.0.17763 and lacks an export that the `ort` build (DirectML 1.15.4) needs. The Full gate copies the matching DLL next to the test executables; the targeted gate, which `AGENTS.md` prescribes for every normal change, does not. `scripts\git-gate-native.ps1 push` then fails at "overlay-backend test": the test executable exits with 0xc0000138 (STATUS_ORDINAL_NOT_FOUND) before a single test runs. GitHub's Windows image has a newer system DLL, so CI does not show it.
Found by: the first targeted gate run on windows-worker at 2d55575248c5ea1c7e3008554325b98edbf13002 on 2026-10-08 (exit 1 after 2.1 minutes; the same at five other commits).
Fix plan: move the staging step of ci.ps1 into a function both gates call, for overlay-backend and slint-experiment.
Fix proposed: pull request #234 (commit 0e16f620ce433f5c4e0c04b4e37a33715b2f1900). Verified on windows-worker at that commit on 2026-10-10: `scripts\git-gate-native.ps1 push -Base origin/master` now runs the backend tests (726 passed, 1 failed: the test of D-014) where it exited with 0xc0000138 before.
Closed by: #234, merged through #239, master f2122d087e43ddeaea3f5df78d846ce73d883780

### D-014 A backend test passes alone and fails inside the full suite on the Windows worker   Severity: P3   Status: Open
Evidence: overlay-backend/src/ai/tests.rs:75 - `"a queued stream kept a permit after its receiver was dropped"` (test `ai::tests::queued_stream_stops_when_receiver_is_dropped`; it takes two permits of the process-wide `AI_SEMAPHORE` and waits at most five seconds to get them back)
Scenario: on windows-worker, `cargo test --manifest-path overlay-backend\Cargo.toml` with four test threads fails this one test on every run (six runs at three commits, 726 or 724 others passing), while the same test alone with one thread passes five times out of five. GitHub CI passes it. The semaphore is shared by every test in the binary, so the outcome depends on what else runs beside it and how fast the machine is. The code under test may be correct; the test cannot tell.
Found by: the first backend test run on windows-worker at 2d55575248c5ea1c7e3008554325b98edbf13002 on 2026-10-08. Not investigated further.
Fix plan: give the test its own semaphore, or hold the lock that serialises the tests which use the shared one.
Investigated on windows-worker at 0e16f620 on 2026-10-10: the lib suite with four test threads fails this test in five runs out of five (726 passed, about 11 seconds); with one test thread 727 pass; the test passes alone, with the whole `ai` module, and paired with each of the other 43 test modules one at a time. No single module is the cause.
Fix proposed: pull request #237 (commit a67564b1e59e6c43a8e5445d9458893e42f94060): the deadline of the test becomes thirty seconds. Verified on windows-worker at that commit: five runs of the lib suite with four test threads, 727 passed each time. The test still shares the semaphore with its neighbours.
Status note 2026-10-10: #237 is on master through #239 and the test passes on windows-worker. The entry stays open: the test still shares the process-wide semaphore with its neighbours.
Closed by:

### D-015 Russian text appears in the English interface   Severity: P3   Status: Closed
Evidence: slint-experiment/src/bin/overlay_host/settings_hermes.rs:38 - `"выключен".to_string()` (Settings, Hermes: "Status: выключен"); slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:1256 - `"Микрофон"` (speaker labels "Микрофон" and "Система" in the transcript window); overlay-backend/src/journal/time.rs:29 - the `(МСК)` suffix of every session date in the archive
Scenario: with the interface language set to English these strings stay Russian. `AGENTS.md` calls a hardcoded Cyrillic literal without `@tr()` a bug; these three are built in Rust, where the `.slint` i18n guard does not look.
Found by: the Slint MCP audit on windows-worker on 2026-10-09 (builds of 8cf4904 and 77ad476, English interface): element labels read through MCP and screenshots.
Fix plan: route the three strings through the translation table the Rust side already uses for other labels.
Fix proposed: pull request #236 (commit 7262b9f993b11a859e78da151d27ee6fe13212ed) for the three places named above and the bridge error texts. Verified live on windows-worker at that commit in both languages ("Status: off", "Microphone", "System", "(MSK)"; Russian unchanged). Still Russian after it: `"Удаление не удалось (файл занят?) — повторите"` in aux_windows/archive.rs, and the class is wider (a script counts 829 lines with Cyrillic in the host Rust sources, comments included).
Closed by: #236 (the places named in the entry; the wider class stays open as noted), merged through #239, master f2122d087e43ddeaea3f5df78d846ce73d883780

### D-016 Settings shows a hard-coded knowledge-base size that differs from the parser's count   Severity: P3   Status: Closed
Evidence: slint-experiment/ui/settings_panel.slint:1997 - `Embedded knowledge base — 1,696 entries`
Scenario: the number is a literal in the UI text. A replica of `kb::parse` over the three knowledge files at 8a38bac counts 1652 entries. Whichever is right, the literal goes stale with every edit of the knowledge files.
Found by: the Slint MCP audit of the Settings tabs on 2026-10-09 against the count made for docs/architecture.md. The exact figure was not taken from a run of the Rust code.
Fix plan: show `kb::all().len()`.
Fix proposed: pull request #232 (commit 4ea3f2d): both labels lose the number. The literal was 1643 knowledge entries plus 53 snippets in June 2026.
Closed by: #232, merged through #239, master f2122d087e43ddeaea3f5df78d846ce73d883780

### D-017 Several controls are not exposed as controls to accessibility and to the MCP audit   Severity: P3   Status: Open
Evidence: slint-experiment/ui/settings_panel.slint (the 16 navigation entries), slint-experiment/ui/archive.slint (the "Cancel" and "Delete" choices of the delete confirmation), slint-experiment/ui/overlay_bar.slint (toggle chips)
Scenario: read through Slint MCP, the Settings navigation entries and the two buttons of the delete confirmation are plain `Text` elements with no role, and the bar's toggle chips (stealth, auto-tile, lock, audio) report no checked state. A screen reader cannot tell them from labels, and an automated audit can click them only by position and cannot read whether a toggle is on.
Found by: the Slint MCP audit on windows-worker on 2026-10-09: element roles per window (the bar exposes 19 buttons; a Settings page exposes only its content controls and "Close").
Fix plan: give the entries `accessible-role: button` or `tab`, and the chips `accessible-checked`.
Addition 2026-10-10: in the Russian interface the bar's accessibility labels are English ("Session archive", "Settings", "Help"): slint-experiment/ui/overlay_bar.slint uses plain strings for `a11y:`, not `@tr()`. The Settings language combobox does not react to an MCP click, an accessibility action or a set value on its list item.
Partly fixed by pull request #240, on master through #243 (checkable state for the toggle chips, a role and state for the Settings navigation entries, the bar labels through `@tr`). The delete confirmation buttons of the archive are not covered.
Closed by:

### D-018 The app exits at startup on a machine without OpenGL   Severity: P2   Status: Open
Evidence: slint-experiment/src/bin/overlay_host_windows.rs:722 - `let _ = slint::BackendSelector::new()` with `.backend_name("winit".into())` and no renderer fallback
Scenario: on Winbrat (a virtual machine without a GL driver) `overlay-host.exe` logs its startup, registers hotkeys and then ends with "Error: Failed to initialize OpenGL driver: Could not locate glCreateShader symbol". No window appears and nothing tells the user why. With the environment variable `SLINT_BACKEND=winit-software` the same binary starts and works. A user on a virtual desktop or with a broken GPU driver gets a program that silently does not open.
Found by: the first start of the QA build of 8cf4904 on windows-worker on 2026-10-09; the software renderer was confirmed as the workaround in the same session.
Fix plan: on that error, retry with the software renderer and log the fallback.
Fixed by pull request #241 (Slint 1.18.1). Seen on windows-worker: the 1.18.1 build starts without `SLINT_BACKEND=winit-software`, where the 1.17.1 build exits.
Closed by: #241, merged through #243, master 4fc4fe286ce531525f4ccdf0ec5b48a856e56f83
Reopened 2026-10-12: Slint is back at 1.17.1 because 1.18.1 cuts off the end of a scrolled Settings tab (the content height of a conditional block with word-wrapped text is under-reported; upstream names this limit in slint-ui/slint pull request 13124). With the same code, the real mouse wheel reaches the last control of "AI providers" on 1.17.1 and stops 63 px short on 1.18.1. The fix plan above (retry with the software renderer) is open again.
Audit 2026-12-24 (`b780a6fd`, Slint 1.19.1): starts on Windows with system OpenGL 1.1 and reaches the last Settings toggle in RU and EN; stays open until tested on a host completely without OpenGL.

### D-019 `mask_host` keeps query values, fragments and a host behind extra slashes   Severity: P2   Status: Closed
Evidence: overlay-backend/src/config.rs:1927 - `format!("{scheme}***{port}{path}")` (and overlay-backend/src/config/tests.rs:1744 - a test that expects `"http://***:18902?token=secret123"`)
Scenario: the function blanks the host and returns the rest of the URL unchanged. It is used for the server-settings import preview and by the diagnostics redactor, so `http://host:18902/v1?token=SECRET` keeps its token, and `//192.168.0.142:18902/v1` or `http:///192.168.0.142/v1` keep the address. It needs a base URL that carries a token in its query string, or a malformed URL, to matter.
Found by: the Grok audit on master 37c1230 (docs/audit-grok/wave1_worker3_config.md finding 2 and wave4_worker1_privacy.md finding 2); confirmed in source by the lead and demonstrated by three failing tests in CI at da058978a30acba39336851e9c4185c1273a0e46.
Fix proposed: pull request #233 (commit 612a770a08ae72b7bff49fb6795ca23d42ef41ce): query and fragment become `?***` and `#***`, leading slashes are kept and the host behind them is masked.
Closed by: #233, merged through #239, master f2122d087e43ddeaea3f5df78d846ce73d883780

### D-020 The archive heading keeps the old session count after a delete   Severity: P3   Status: Closed
Evidence: slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:158 - `p.set_summary(SharedString::from(total.to_string()));` (the only place that sets the count; the delete handler rebuilds the rows only)
Scenario: open the archive with four sessions, delete one: the heading still reads "Session archive (4)" above three rows until the window is opened again.
Found by: the Slint MCP audit on windows-worker on 2026-10-10 (build of 7262b9f, a synthetic session deleted with the archive's own button); then read in source.
Fixed by pull request #238 (commit a0c8edf9bae5a71acf106d5483ea057580934182): the delete handler re-reads the count.
Closed by: #238, merged through #239, master f2122d087e43ddeaea3f5df78d846ce73d883780

### D-021 `redact_urls` passes several URLs to `mask_host` as one when they are not separated by whitespace   Severity: P3   Status: Closed
Evidence: slint-experiment/src/bin/overlay_host/diagnostics.rs:134 - `let end = tail.find(char::is_whitespace).unwrap_or(tail.len());`
Scenario: a log line such as `http://first.internal/v1,http://user:secret@second.internal/v1` is cut only at whitespace, so the second URL is treated as part of the first one's path and stays as it is. It needs two URLs joined by punctuation in a log line or a report.
Found by: independent review of pull request #233 (pi, gpt-sol-latest) on 2026-10-10; read in source by the lead. Not demonstrated by a test.
Fix plan: end a URL at the characters that cannot belong to it (comma, semicolon, quotes, angle brackets), or scan the remainder for a further scheme.
Closed by: #246, master 449054081e700b730426d5cb24b685c7d27d5d48, released in v0.38.1-rc.4

### D-022 Settings opens on the thirteenth tab   Severity: P3   Status: Closed
Evidence: slint-experiment/ui/settings_panel.slint:92 - `in-out property <int> active-tab: 0;` (and line 764: `label: @tr("Stealth"); ... tab-index: 0;`)
Scenario: the default tab index is 0 and index 0 belongs to "Stealth", the thirteenth entry of the navigation list. A first open of Settings lands on Stealth instead of the first entry, "Profile + context".
Found by: the Slint MCP check of the combined build on windows-worker on 2026-10-10 (the checked navigation entry right after opening Settings); then read in source. It may be deliberate; no comment says so.
Fix plan: decide the intended first tab, then set the default to its index.
Closed by: #246, master 449054081e700b730426d5cb24b685c7d27d5d48, released in v0.38.1-rc.4

### D-023 The bar's state word stays English in the Russian interface   Severity: P3   Status: Closed
Evidence: slint-experiment/src/bin/overlay_host/tile_controller.rs:850 - `o.set_status_text(SharedString::from("recording"));` (also "idle" at lines 855 and 916, and overlay_host_windows.rs:777)
Scenario: with the interface in Russian the first pill of the bar reads "recording" or "idle" while its neighbours read "спросить", "захватить", "старт". Same class as D-015: text built in Rust.
Found by: screenshots of the Russian bar on windows-worker on 2026-10-10.
Fix plan: check first whether the word is also used as a key (the tray uses the same word for its state); if so, translate at the point of display only.
Closed by: #246, master 449054081e700b730426d5cb24b685c7d27d5d48, released in v0.38.1-rc.4

### D-024 A silent uninstall waits forever on a question whose default answer deletes the user's data   Severity: P2   Status: Closed
Evidence: scripts/slint-installer.nsi:125 - `MessageBox MB_YESNO|MB_ICONQUESTION "Удалить также ваши данные (настройки, история сессий, записи) и скачанные модели ИИ?...` (no `/SD`)
Scenario: `uninstall.exe /S` removes the program files, then shows this box although it runs silent, because the box has no silent default. A script or a package manager that uninstalls silently hangs with the registry key still present. The default button is Yes, which removes `%APPDATA%\suflyor` and the downloaded models.
Found by: the install smoke of v0.38.1-rc.4 on windows-worker on 2026-10-10: the uninstaller was still running after five minutes; it was ended without an answer and the data was intact.
Fix plan: `/SD IDNO` on the box, and `MB_DEFBUTTON2` so that Enter keeps the data.
Closed by: #249, master 1161c72e96bd37ab276585325b9bd919e6ead89f, released in v0.38.1-rc.5. Checked on windows-worker: the silent uninstall of the built installer ended by itself and left the user data in place.

### D-025 Texts that stay English in the Russian interface   Severity: P3   Status: Closed
Evidence: slint-experiment/ui/archive.slint:381 - `a11y: "Rename session";` (also "Regenerate name from transcript", "Delete session", "View transcript" at lines 386 to 396); slint-experiment/src/bin/overlay_host/tile_ask.rs:296 - `"F9 ask · live"` and :311 `"F9 manual ask"`; slint-experiment/src/app_state.rs:266 - `"AI bridge call failed (see overlay-host.log for diagnostic)"`
Scenario: with the interface in Russian the four row buttons of the archive announce English names, a tile opened with F9 has an English title, badge and state word ("error"), and its error text is English. Same class as D-015 and D-023: text that does not go through `@tr`, so the i18n guard does not see it.
Found by: the Slint MCP pass of v0.38.1-rc.4 in Russian on windows-worker on 2026-10-10 (rule "untranslated" of the audit script, then read in source).
Fix plan: `@tr` for the four archive names; the tile title, badge and error text through the language-aware helpers that the bar status already uses.
Closed by: #249, master 1161c72e96bd37ab276585325b9bd919e6ead89f, released in v0.38.1-rc.5, for the texts named here. The wider class (text built in Rust in one language) is D-030.

### D-026 F3 does nothing after an answer to F9 or to a typed question   Severity: P2   Status: Closed
Evidence: slint-experiment/src/bin/overlay_host/tile_ask.rs:119 - `s.last_question = Some(out.display_question);` (line numbers of master 03fc755; the only writers of `last_question` were the auto-tile path, F6 and F3 itself; the streaming ask of F9 never wrote it)
Scenario: the user presses F9, reads the answer, presses F3 to refine it. The log says `tile:error: {"message":"Reask: no previous Q/A yet — ask AI first."}` and nothing appears, because `tile:error` has no UI.
Found by: live run against a stand-in AI endpoint on windows-worker on 2026-10-11 (first run of an answered tile on the worker), then read in source.
Fix plan: remember a finished manual ask; show a notice tile when there is nothing to re-ask.
Closed by: #249, master 1161c72e96bd37ab276585325b9bd919e6ead89f, released in v0.38.1-rc.5

### D-027 Five windows show std-widgets in the light default on a dark window   Severity: P3   Status: Closed
Evidence: slint-experiment/ui/text_ask.slint:15 - `import { LineEdit, Button } from "std-widgets.slint";` with no `Palette.color-scheme` in the file (also wizard.slint, recover_offer.slint, help.slint, macos_ai_setup.slint; master 03fc755)
Scenario: the "write a question" window has a white field and a saturated blue button in the three dark schemes; the wizard has light grey buttons. Every other window sets the palette from `Theme.is-light`.
Found by: captures of the question window and of the seven wizard steps on windows-worker on 2026-10-11.
Fix plan: the same `widgets-light` lines as the other windows, and a test that requires them.
Closed by: #249, master 1161c72e96bd37ab276585325b9bd919e6ead89f, released in v0.38.1-rc.5

### D-028 A tinted pill fails the contrast rule against its own tint   Severity: P2   Status: Closed
Evidence: slint-experiment/ui/tile.slint:616 - `background: root.trigger-color.with-alpha(0.18);` with the text in the same colour (master 03fc755); the colour came from Rust as an RGB literal (bar_tray.rs:45, tile_ask.rs:306 and 37 more)
Scenario: light scheme: the bar's state word measured 1.60:1, the tile badge "F9 manual ask" 2.22:1, "AI streaming" 2.26:1. Dark schemes: danger, accent and muted on their own 18 percent tint compute to 4.0 to 4.4:1.
Found by: measured contrast in the capture matrix of v0.38.1-rc.4 (2026-10-10) and of the tile captures (2026-10-11); the dark values are computed from the theme tokens.
Fix plan: the host names a tone, the theme owns the colours, and one pair `tint` / `on-tint` defines a tinted pill.
Closed by: #249, master 1161c72e96bd37ab276585325b9bd919e6ead89f, released in v0.38.1-rc.5

### D-029 A request that the server never answers is reported as a refused connection   Severity: P3   Status: Closed
Evidence: overlay-backend/src/ai/stream.rs:212 - `return Err(anyhow!("AI connection error"));` (master 03fc755), which `classify_ai_error` reads as "AI bridge unreachable (connection refused)"
Scenario: the endpoint accepts the request and sends nothing. The tile shows "Asking AI…" for 120 seconds and then says the connection was refused, while the log says `transport error (timeout)`.
Found by: live run against the stand-in endpoint in its "never answer" mode on windows-worker on 2026-10-11.
Fix plan: keep the failure kind, which has no address in it, in the message.
Closed by: #249, master 1161c72e96bd37ab276585325b9bd919e6ead89f, released in v0.38.1-rc.5

### D-030 Text that the host builds in Rust exists in one language only   Severity: P3   Status: Open
Evidence: slint-experiment/src/bin/overlay_host/settings_updates.rs:47 - `set_update_status` with `"Проверка GitHub…"`; slint-experiment/src/bin/overlay_host/settings_import_export.rs:103 - `"import cancelled"` (master 1161c72; a script over the sources counts 62 Russian and 44 English string literals passed straight to a Slint setter, not counting the 12 state words that the bar translates itself)
Scenario: the English interface shows Russian status lines in Updates, local AI, Hermes, diagnostics, memory and the transcript window; the Russian interface shows English ones in the connection tests, import and export, and the wizard (`[err] no Groq API key set`). A comment in transcript.rs says Rust-built Russian is allowed, so part of this is a recorded choice, not an oversight.
Found by: script over the sources on 2026-10-11; the wizard and tile cases were also seen live.
Fix plan: one helper per module in the style of `status_copy.rs` and `tile_text.rs`, and a guard test that fails on a literal with letters passed to a setter. The same pass can replace the 118 `[ok]` / `[err]` / `[--]` markers by a state the UI draws.
Addition 2026-10-11 (T6/R5/A6): the code-level map of the tile, transcript and archive windows finds the same defect; a second independent reading confirms it. These additional cases have NOT been reproduced live. Evidence at master 2a7c08d3165243093c15c637d2c9cd19f59be4d7: slint-experiment/src/bin/overlay_host/tile_followup.rs:235,267,275,282,696 sets status literals without a locale check; slint-experiment/src/bin/overlay_host_windows.rs:3102 and slint-experiment/src/bin/overlay_host/tile_controller.rs:849 do the same, and slint-experiment/ui/tile.slint:395 displays `root.source-label` unchanged. slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:542,574 sets Russian speaker labels, and :658,707,1092,1100 sets speaker-detection status or error text without a locale check. slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:573,594,626-629,726 builds summary status, error text and titles in one language. The selected interface language does not change these strings. Extend the module language helpers; the transcript error styling is a separate defect, D-049.

### D-031 Shift+Alt+1 with no selected text does nothing visible   Severity: P3   Status: Closed
Evidence: log of the run: `Shift+Alt+1 — read selection (clipboard)` then `sa1: copied 0 chars from selection`; no window, no status change
Scenario: the user presses the read-aloud key with nothing selected (or in an application that does not answer Ctrl+C) and cannot tell whether the key works.
Found by: the 13-key pass on windows-worker on 2026-10-11.
Fix plan: a short status on the bar, as the other keys that cannot act already do.
Closed by: #251, master 84a4173939f2f165d6e99e389dd4eb4dfdff1550; not released yet

### D-032 `cargo fmt --check` does not see the modules of `overlay_host/`   Severity: P3   Status: Duplicate of D-010
Evidence: slint-experiment/src/bin/overlay_host/status_copy.rs:196 - a 109-character function signature, `pub(super) fn manual_tile_placeholder(deep_locked: bool, has_transcript: bool, is_ru: bool) -> &'static str {`, which rustfmt would wrap (master 1161c72); slint-experiment/src/bin/overlay_host.rs:19 - `include!("overlay_host_windows.rs");`
Scenario: the host's modules are declared with `#[path]` inside a file that is pulled in with `include!`, and rustfmt does not follow `include!`. The format step of the gate therefore passes whatever those 36 files look like.
Found by: the worker's `cargo fmt` on 2026-10-11 changed nothing in a new file with an over-long line under `overlay_host/`, while it reformatted files outside it.
Fix plan: a gate step that runs `rustfmt --check --edition 2021` on the files under `src/bin/overlay_host/`, after one formatting commit.

### D-033 Four messages of the session archive are written to a line that is not drawn   Severity: P3   Status: Closed
Evidence: slint-experiment/ui/archive.slint:277 - `if root.retranscribe-busy : Text {` is the only place that shows `retranscribe-status`; slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:372 - `p.set_retranscribe_status(SharedString::from("Активную сессию удалить нельзя"));` with `retranscribe-busy` false (also :425 a failed delete, :527 not enough data for a summary, :695 an empty saved summary; master 4134f93)
Scenario: the user deletes the running session, or a delete fails, or asks for a summary that cannot be built: the handler returns after setting a text nobody sees, and the button looks dead. "Regenerate name" has three more silent returns (no transcript, a cloud provider, no name from the AI).
Found by: read in source on 2026-10-11 after "Regenerate name" on a session without a transcript showed nothing in a live run on windows-worker. The four messages were not reproduced live.
Fix plan: a notice line of its own, shown when no job runs, in both languages.
Closed by: #251, master 84a4173939f2f165d6e99e389dd4eb4dfdff1550; not released yet

### D-034 Failed memory saves dismiss the tile and transcript editors   Severity: P2   Status: Open
Evidence: slint-experiment/src/bin/overlay_host/tile_copy.rs:324 - `let _ = store_note(verbatim, None, "none");` discards the failure returned at :351-360; :450-458 clears marks after saving, and :563-565 clears pending capture and text regardless of success. slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:149-175,221-223 calls the same helper and clears the editor state. slint-experiment/ui/tile.slint:898 shows the editor only while a mark or pending capture exists.
Scenario: the user approves an edited memory note while the store cannot open or write. The save fails, but the editor closes and the approved edits are no longer available there for retry.
Found by: code-level map of the tile and transcript windows on 2026-10-11 (T2/R3); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: return save success from the shared helper and clear marks, pending capture and edited text only after success in both windows.

### D-035 A failed initial push-to-talk transcription leaves the tile busy   Severity: P2   Status: Open
Evidence: slint-experiment/src/bin/overlay_host/tile_ptt.rs:144 - `tile.set_followup_busy(true);`; :311-344 calls `ptt_tile_error` and returns for empty recognition or an STT error, but the helper at :54-71 does not clear busy. The per-tile stream sink is constructed only at :398. slint-experiment/src/bin/overlay_host/tile_controller.rs:821-851 clears only the shared streaming slot on session stop.
Scenario: the first push-to-talk request recognizes no speech or fails transcription. The tile shows an error but follow-up remains disabled; stopping the session does not repair this independent tile through the shared-slot handler.
Found by: code-level map of the tile window on 2026-10-11 (T4); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: clear follow-up busy in `ptt_tile_error` on every transcription failure.

### D-036 Copy all omits transcript utterances beyond the display limit   Severity: P2   Status: Open
Evidence: slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:453 - `const TRANSCRIPT_DISPLAY_CAP: usize = 2000;`; :1249 applies the cap before :1260 builds `utts_display`, which :1301,1338 passes to the action handlers. The copy handler at :275-289 formats only that vector. slint-experiment/ui/transcript.slint:846 says to use Copy all for the full transcript.
Scenario: a session contains more than 2,000 utterances. Copy all exports only the display subset, despite the footer promising the full transcript. The remaining utterances stay in storage but are omitted from this export.
Found by: code-level map of the transcript window on 2026-10-11 (R1); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: pass the full utterance vector separately to Copy all while retaining the display-vector mapping for checked rows and playback.

### D-037 Direct tile creation bypasses the sixteen-window limit   Severity: **P2**   Status: Candidate
Evidence: slint-experiment/src/bin/overlay_host_windows.rs:1922,1925-1929 defines the sixteen-tile cap and applies it only after receiving a queued request. slint-experiment/src/bin/overlay_host/tile_ask.rs:541, slint-experiment/src/bin/overlay_host/read_aloud.rs:163 and slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:932 push tiles directly. slint-experiment/src/bin/overlay_host/window_lifecycle.rs:439-449 updates the count without eviction.
Scenario: the user opens tiles through direct creation paths. The live window count can exceed sixteen without evicting the oldest tile. A freeze is not established.
Found by: code-level map of the tile window on 2026-10-11 (T1); confirmed live on Windows `b780a6fd` (2026-12-24): 18 windows opened via F9, F8, read-aloud, and archive without eviction.
Fix plan: routed every tile spawn and restore path (auto-poll, F9, PTT, F8/Vision, read-aloud, archive, restore-tile, +tile) through a unified `push_live_tile` helper in `tile_window.rs` that enforces `MAX_LIVE_TILES = 16` and cancels evicted tile streams, term lookups, speech, and conversations.

### D-038 Busy tile menu actions close the menu without acting   Severity: P2   Status: Open
Evidence: slint-experiment/ui/tile.slint:60-92 gives menu rows no disabled state; :495-518 shows Regenerate and Smart cloud but suppresses their callbacks while `followup-busy`, then closes the popup. slint-experiment/src/bin/overlay_host/tile_ask.rs:424,506 and slint-experiment/src/bin/overlay_host/tile_followup.rs:353 allow busy tiles to expose these actions.
Scenario: the user opens the menu while an answer is in progress and clicks Regenerate or Smart cloud. The row looks actionable, but the popup closes without dispatching the request.
Found by: code-level map of the tile window on 2026-10-11 (T3); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: bind disabled appearance and interaction to follow-up busy instead of silently accepting the click.

### D-039 Whole-answer selection cannot request memory capture   Severity: P2   Status: Open
Evidence: slint-experiment/ui/tile.slint:877-892 uses a read-only `TextEdit` with copy and select-all handling but no capture callback. slint-experiment/ui/controls.slint:131-139 connects Add selection to memory only in `SelectableText`. slint-experiment/src/bin/overlay_host/tile_copy.rs:482-484 supports the whole-answer buffer through a negative block index.
Scenario: the user selects text across answer blocks in whole-answer selection mode. The selected text can be copied, but the field has no action that sends it to the memory approval editor.
Found by: code-level map of the tile window on 2026-10-11 (T5); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: connect the field's selection offsets to the existing capture callback with the whole-answer block index.

### D-040 Tile views hide wide code and the tail of selection text   Severity: P2   Status: Open
Evidence: slint-experiment/ui/tile.slint:781 clips the code container and :833 uses `wrap: no-wrap`; slint-experiment/src/bin/overlay_host/tile_window.rs:161 expands the tile to 800 pixels wide. slint-experiment/src/bin/overlay_host/tile_copy.rs:626 sets a 12,000-byte limit, applied at :648-652. The separate code-copy handler at :290-317 copies the complete code string.
Scenario: code lines exceed the expanded tile width, or the whole-answer selection buffer exceeds 12,000 bytes. The views omit the code's right edge or the selection tail. The selection buffer appends an ellipsis, but does not state its limit; complete code remains available through code-block copy. Permanent source-data loss is not established.
Found by: code-level map of the tile window on 2026-10-11 (T8); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: add horizontal code scrolling and state the selection-buffer limit without truncating the underlying answer.

### D-041 Long transcript utterances have no expansion action   Severity: P2   Status: Open
Evidence: slint-experiment/ui/transcript.slint:698-699 caps each row at 120 pixels and clips it; :754-797 provides text selection and marking but no expansion action. slint-experiment/ui/controls.slint:118 sizes `SelectableText` to its preferred text height. slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:1260,1272 retains the utterance text for the display and copy paths.
Scenario: an utterance needs more than 120 pixels of height. Its ending is hidden in the transcript row, with no way to expand that row, although the text remains copyable.
Found by: code-level map of the transcript window on 2026-10-11 (R2); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: offer row expansion or a scrollable utterance detail view.

### D-042 Transcript audio controls silently reject loading and initial seeking   Severity: P2   Status: Open
Evidence: overlay-backend/src/session_audio.rs:124 checks file existence, while :89-93 requires at least one readable recording channel. slint-experiment/src/bin/overlay_host/transcript_player.rs:438 returns false on load failure. slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:373-380 has no failure branch for Play, and :398 wires seeking directly to `seek_fraction`. slint-experiment/src/bin/overlay_host/transcript_player.rs:475-482 seeks only when a player already exists.
Scenario: recording files exist but neither channel is readable, or the user seeks before the player loads. Play or seek does nothing without an explanation; the Play failure does not clear the audio-available state. One readable channel is enough for loading, so a single unreadable channel does not establish this failure.
Found by: code-level map of the transcript window on 2026-10-11 (R4); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: show a load failure and ensure the session player exists before seeking.

### D-043 Transcript copy feedback acknowledges both actions   Severity: P2   Status: Open
Evidence: slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:32 sets one `copied` flag and :36 clears it. slint-experiment/ui/transcript.slint:330,355 uses that flag for both Copy all and Copy selected. slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:310-311 returns without feedback when no rows are checked.
Scenario: either copy action succeeds and both buttons say Copied, including the action the user did not perform. Copy selected remains clickable with no checked rows and then gives no feedback.
Found by: code-level map of the transcript window on 2026-10-11 (R6); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: track acknowledgment per copy action and disable Copy selected when no rows are checked.

### D-044 Archive query failures appear as empty results   Severity: P2   Status: Open
Evidence: slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:137,187,198 converts list and search failures to empty vectors with `unwrap_or_default()`. slint-experiment/ui/archive.slint:87,95 starts with empty results and unavailable false; :325-328 displays the empty-state message. slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:154-155 separately marks a failed store open unavailable.
Scenario: an archive list or search query fails, or the initial list is still loading. The window reports no archived sessions or no matches rather than a query error or loading state. A store-open failure is handled separately and is not part of this claim.
Found by: code-level map of the archive window on 2026-10-11 (A1); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: distinguish loading, query failure and successful empty results.

### D-045 Archive browsing stops at 300 sessions without a notice   Severity: P2   Status: Open
Evidence: slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:107 sets `ARCHIVE_LIST_CAP` to 300; :138 counts every session, :144 caps displayed rows, and :158 sets the heading to the full count. :187-191 reapplies the cap when the search field is empty. slint-experiment/ui/archive.slint:318-552 has no overflow notice or paging action.
Scenario: the archive contains more than 300 sessions. The heading counts them all, but browsing shows only the first 300 and gives no explanation for the missing rows. Search remains available.
Found by: code-level map of the archive window on 2026-10-11 (A2); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: disclose the browsing limit and offer paging or guidance to find older sessions with search.

### D-046 Archive name generation allows overlapping jobs   Severity: P2   Status: Open
Evidence: slint-experiment/ui/archive.slint:396-400 leaves Regenerate name enabled during generation. slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:346-347 spawns a request on every eligible click and :361-365 saves its result. slint-experiment/src/session_namer.rs:187-211 runs the completion without a generation latch.
Scenario: the user requests a new name more than once before a prior request finishes. Jobs overlap and their completion order determines the saved name, so an earlier request can overwrite a later result.
Found by: code-level map of the archive window on 2026-10-11 (A3, generation); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: latch name generation for the session and disable its action until that job ends.

### D-047 A failed archive rename dismisses the editor   Severity: P2   Status: Open
Evidence: overlay-backend/src/session_names.rs:95-101 logs persistence failure without returning it. slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:278-288 calls that helper, sets `renaming-index` to -1 and refetches the list. :1063 reads the displayed name back from storage.
Scenario: the user submits a typed session name and the write fails. The editor closes without reporting failure and the row reloads its stored name, leaving no editing state for retry.
Found by: code-level map of the archive window on 2026-10-11 (A3, rename); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: propagate persistence failure and retain the rename editor and typed name until saving succeeds.

### D-048 Archive retranscription does not update the transcript view   Severity: P2   Status: Open
Evidence: overlay-backend/src/re_transcribe.rs:277-281 returns fresh transcript lines, and :298-305 passes them to summary generation. overlay-backend/src/runtime.rs:275-359 persists summary sources in a conspect, not catalog utterances. slint-experiment/src/bin/overlay_host/aux_windows/archive.rs:651 refreshes archive rows, but :503-507 still opens the transcript from catalog utterances.
Scenario: retranscription builds a summary from fresh recognition. Opening the session transcript afterward still shows the prior catalog utterances, so the summary and transcript view use different sources. This does not establish that the summary is incorrect.
Found by: code-level map of the archive window on 2026-10-11 (A5); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: preserve and expose a versioned retranscript without overwriting the original live timestamps.

### D-049 Transcript speaker errors use the progress text style   Severity: P3   Status: Open
Evidence: slint-experiment/src/bin/overlay_host/aux_windows/transcript.rs:658,707 sends speaker-detection failures to `diar-status`. slint-experiment/ui/transcript.slint:557-562 draws the same status property for progress and errors with `color: Theme.text-muted` and no failure state.
Scenario: speaker detection fails or its result cannot be saved. The error appears with the same style as progress rather than a failure state. The untranslated text is part of D-030, not a second localization entry.
Found by: code-level map of the transcript window on 2026-10-11 (R5, styling); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: expose a failure state separately from progress and bind its text style to the theme's failure role.

### D-050 Archive Delete text bypasses theme foreground roles   Severity: P3   Status: Open
Evidence: slint-experiment/ui/archive.slint:625-627 uses `Theme.danger` for the Delete background, but :635 sets its text to `#ffffff`. slint-experiment/ui/theme.slint:48 changes the danger colour by scheme.
Scenario: the user changes the theme scheme. Delete keeps white text on every danger fill instead of using a theme-owned foreground role. A contrast failure is not measured.
Found by: code-level map of the archive window on 2026-10-11 (A6, colour); confirmed by a second independent reading and citation checks against master 2a7c08d3165243093c15c637d2c9cd19f59be4d7. NOT reproduced live.
Fix plan: use a reviewed danger-foreground role for the button text.

### D-051 macOS MLX installed state and buttons can refer to another selected model   Severity: **P1**   Status: Candidate
Evidence: current tree 26928b6, slint-experiment/src/bin/overlay_host/settings_controller.rs:156 calls `populate_token_status(&win, cfg)` before :477 calls `settings_mlx::wire(&win, cfg)`; :1615 calls `settings_mlx::populate(win)`. slint-experiment/ui/settings_panel.slint:212,226 defaults both model indices to 0. slint-experiment/src/bin/overlay_host/settings_mlx.rs:281-282 snapshots those indices, :312-318 starts their checks, and :209-216 later loads the saved indices. :192-199 checks `installed_snapshot(role.model())` and applies the result without comparing the current selection; :35-48 writes shared per-role booleans regardless of model index. slint-experiment/ui/settings_panel.slint:2177-2187,3169-3179 leaves both model selectors enabled during jobs; :2238,2247,3228,3237 enables buttons from the shared installed/busy/checking state. slint-experiment/src/bin/overlay_host/settings_mlx.rs:235 dispatches Enable for text using the current index, while :112 applies an install result for the captured role without a selection guard.
Scenario: on macOS, save Gemma as the text model, install LFM but not Gemma, restart, then open Settings > AI providers. The selector shows Gemma, but the initial LFM check can mark it Installed, disable Download / Resume and enable Enable for text for the absent Gemma. Changing either role's model while a check or download is pending also allows an earlier model's completion to overwrite the selected model's state.
Found by: Known, not fixed here in rc.7 release notes and regress-ui finding 1; reproduced live on macOS `b780a6fd` (2026-12-24).
Fix plan: `settings_mlx::sync_model_indices` now loads saved text/vision model indices before `settings_mlx::populate(win)`; `refresh`, `install`, and `enable` callbacks guard UI updates by per-slot generation and currently selected role, refreshing the active selection if it changed mid-operation.

### D-052 macOS Enable for text overwrites an independently selected Vision provider   Severity: P1   Status: Candidate
Evidence: current tree 26928b6, slint-experiment/ui/settings_panel.slint:2246-2248 dispatches `mlx-text-enable()` from Enable for text. slint-experiment/src/bin/overlay_host/settings_mlx.rs:233-236 passes the selected text role to `enable`; :143-147 sets `config.vision_provider = "same".into()` whenever that role is Gemma, without checking the prior Vision choice. :157 saves the configuration; :173-179 sets `window.set_vision_provider_index(1)` on success. slint-experiment/src/bin/overlay_host/settings_vision.rs:27-28 maps `"off" => 0` and `"same" => 1`.
Scenario: on macOS, choose OpenAI or Off for Vision, select Gemma in the managed MLX text card and click Enable for text. If activation and saving succeed, the persisted Vision provider and its displayed selection become Same as text model instead of preserving the independent choice.
Found by: Known, not fixed here in rc.7 release notes and regress-ui finding 2; confirmed in source at `b780a6fd` (2026-12-24).
Fix plan: removed Gemma's forced `vision_provider = "same"` and UI index overwrite in `apply_mlx_enable_config`; updates `vision_same_available` and reflects the preserved Vision provider while still switching `"same"` to `"off"` when enabling text-only LFM. Added unit tests covering all Vision providers.

### D-053 Auto-tiles drop short question clauses after a statement   Severity: P2   Status: Open
Evidence: current tree 26928b6, overlay-backend/src/runtime/trigger_detect.rs:225 requires an alphanumeric ratio of at least 0.60; :230 retains only tokens of at least 3 characters and :232-233 rejects fewer than 2 such tokens. :497,505 applies the speech filter to the full line before extracting a question. :393-396 splits at question marks and periods followed by whitespace; :425-426 reapplies the speech filter per clause before checking the leading interrogatives at :430-435 (including `"как "` at :299). :468-479 scans clauses backwards and returns None if none qualifies; :515,521-525 only falls back to configured keywords.
Scenario: normal auto-tiles, no matching keyword, one transcript line `Мы обсудили архитектуру. Как же?`. Step 1: the full line has 26 alphanumeric characters out of 32 (above 0.60) and 3 distinct qualifying tokens: `обсудили`, `архитектуру`, `Как`, so it passes. Step 2: the period and question mark split it into `Мы обсудили архитектуру.` and `Как же?`. Step 3: the question has 5 alphanumeric characters out of 7 (above 0.60), but `Как` has 3 characters and `же` only 2; the filter keeps one token and rejects the clause before the `как ` prefix is checked. Step 4: the statement has neither a leading interrogative nor a final question mark; with no matching keyword detection returns None. `Что это?` is not dropped by this condition: both words have 3 characters, its ratio is 6/8, and the `что ` prefix at :298 qualifies it.
Found by: Known, not fixed here in rc.7 release notes and regress-core finding 4; re-read the detector at 26928b6. The earlier report's `Что это?` example is refuted by the current code; no tests or runtime checks were run.
Fix plan: after the full utterance passes the speech filter, allow recognized question clauses without requiring two tokens of at least three characters; retain explicit acknowledgement/repeated-noise exclusions. Add coverage for the statement plus `Как же?`, the accepted `Что это?` control and noise cases.

### D-054 Profile + context title and description have excess height on screen   Severity: Unassigned   Status: Open (unconfirmed in source)
Evidence: current tree 26928b6, slint-experiment/ui/settings_panel.slint:2020-2023 nests the Profile + context SettingsCard in a VerticalLayout with `spacing: 10px`; :2024-2029 defines its description Text with `font-size: Metrics.font-label` and `wrap: word-wrap`, without a height constraint. :2093-2096 defines the context TextEdit with `height: 220px`. slint-experiment/ui/settings_controls.slint:101-105 binds the card's minimum and preferred heights to `card-content.preferred-height`, with padding and spacing tokens; :106-111 defines the title Text without a height constraint, followed by `@children` at :112. slint-experiment/ui/metrics.slint:31-32 defines spacing 8px and padding 12px; :70-71 defines description/title font sizes 11px/12px. These bindings do not establish the reported 36px/48px Text heights or their cause; source confirmation of the screen geometry is unavailable.
Scenario: the reported live Windows measurement at ru, 720x600 gives the title Text a height of 36px and the description Text 48px where 16px and 26px are needed, producing uneven gaps around the description. Setting `vertical-stretch: 0` on both Texts reportedly changed nothing. These measurements and the ineffective change are supplied live evidence, not measurements performed in this source-only task.
Found by: Known, not fixed here in rc.8 release notes and the supplied Windows measurements; layout facts re-read at 26928b6. Cause not established in source; severity remains unassigned pending confirmation.
Fix plan: inspect allocated card/layout/Text bounds and width-dependent text metrics in Slint 1.17.1 at the reported locale and size; establish where extra height is assigned before changing constraints. If confirmed, constrain title/description sizing at the owning layout while preserving wrapping and the 220px editor; compare before/after geometry at ru 720x600 and smaller sizes. Do not repeat the ineffective vertical-stretch-only change or impose 26px on descriptions at every width.

### D-055 Local model status line is Russian in the English interface   Severity: P3   Status: Open
Evidence: overlay-backend/src/local_ai/model_state.rs:365 builds the status text `[!] Gemma 12B QAT fallback: {:.1} GiB на диске. Матрица 8 ГБ VRAM / 16-31 ГБ RAM подтверждена владельцем. Память для vision: неизвестно.` in the backend, outside the `@tr` strings of the `.slint` sources.
Scenario: the interface language is English, the AI provider is the local model. Settings > AI providers shows this line in Russian between English texts.
Found by: live layout check of Settings in English on the Windows worker on 2026-10-12 (capture en-local-same-gigaam-AI_providers-3.png).
Fix plan: have the backend return the state and the numbers, and build the sentence in the UI from a translated string; check the other status texts of model_state.rs for the same pattern.

Needs a live check (not defect entries): T7 - render minimum-size tiles in both locales at high DPI with editor, player and dialog visible, then exercise the controls; R7 - render the transcript at 480 by 320 in both locales at high DPI with eight speakers, warning, status, editor and player, then check scrolling and hit targets; A7 - start a disposable session during pending reindex and inspect whether its active row and stale delete guard become reachable, without deleting it; A8 - render the archive at 480-pixel width in both locales at high DPI with all row actions and a long confirmation title, then check the action hit targets.

## Imported from the Grok audit (docs/audit-grok/, master 37c1230)

The 14 reports hold 119 numbered findings. Each was checked against the source at 37c1230 on 2026-10-10 by a second model (pi, gpt-sol-latest, read-only tools, one run per report) with the instruction to quote the line it read; a script then checked that each quoted line exists at the cited path (91 of the first 115 rows matched on both citations, 21 on one, 2 on none, 1 had no citation). Result: 42 confirmed, 64 partial (the code is as described, the consequence is overstated or mitigated), 8 refuted, 5 need a run of the program.

The table lists the 42 confirmed ones. Evidence level: read in source by a second model; the severity is that model's, not the lead's. The lead re-read three of them: `mask_host` (now D-019), the credentials map and the audio tail. The audio tail is rated P1 by the second model; the lead reads it as at most 200 ms of audio at a stop, which is P2 or P3. None of these rows was demonstrated by a test or a run, except D-019. Partial and refuted findings are not listed, by the rule at the top of this file.

| Source | Sev | Defect | Evidence | Scenario and limits |
|---|---|---|---|---|
| wave1_worker1_persistence#1 | P2 | The pre-migration copy is not guaranteed to be consistent. | `overlay-backend/src/persistence/sqlite_store.rs:60`: `let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");` | The checkpoint result, including SQLite's busy indication, is ignored, and only the main file is copied without protection from concurrent changes. This establishes a missing consistency guarantee, not damage to a particular `.bak` file. |
| wave1_worker1_persistence#3 | P2 | Invalid UTF-8 prevents all events in a journal file from being indexed. | `overlay-backend/src/persistence/indexer.rs:41–42`: `let content = std::fs::read_to_string(path)` / `.with_context( || format!("read journal {}", path.display()))?;` | Any invalid UTF-8 sequence stops reading before individual lines are parsed, and recovery uses the same reading method. The existing test covers invalid JSON in valid UTF-8, not invalid UTF-8. |
| wave1_worker1_persistence#6 | P2 | Journal openings in the same millisecond can append to the same file. | `overlay-backend/src/journal/writer.rs:74–75`: `let rand: u32 = (now_unix_ms() & 0xFFFFFF) as u32;` / `let path = dir.join(format!("{stamp}_{rand:06x}.jsonl"));` | Two openings with the same stamp and millisecond share a file because creation is not exclusive and collisions are not handled. Indexing combines their events under the same filename stem, but `skip_active` excludes the entire shared file rather than being bypassed. |
| wave1_worker1_persistence#10 | P2 | Deleting the SQLite database loses user-maintained memory and diarization data. | `overlay-backend/migrations/0003_memory.sql:3–5`: `-- memory items. Unlike sessions/utterances/ai_turns (a rebuildable projection of` / `-- the JSONL journals), these rows are NOT derived from the journals — they are` / `-- the user's curation, so they MUST survive a catalog re-index.` | The journals cannot restore these tables, despite Store documentation promising lossless recovery. Normal reindexing preserves them and maintenance uses backups and repair without deletion, so loss requires a manual wipe or separate damage. |
| wave1_worker1_persistence#16 | P2 | The journal queue has no size limit and ignores failed sends. | `overlay-backend/src/journal/writer.rs:95`: `let (tx, rx) = mpsc::unbounded_channel::<WriterCmd>();` | A slow disk can grow memory use, and counters updated before an ignored send failure can disagree with the journal. Shutdown reports errors and timeouts and normal stop logs them, but the queue remains unlimited and a timeout releases the task handle without waiting for completion. |
| wave1_worker2_memory#3 | P2 | The validator counts Russian negations without checking their position and does not protect English negation. | `overlay-backend/src/memory/normalize.rs:375–386`: `const NEGATIONS: &[&str] = &["не", "нет", "ни", "нельзя", "без", "никак", "никогда", "ничего", "никто", "никакой"];` | Both cited rewrites pass the checks because Russian negation can move and English `not` can be omitted as an ordinary content word. The model is asked to preserve negation, but its result uses this same validator, and existing tests cover adding or removing Russian negation rather than moving it. |
| wave1_worker2_memory#4 | P2 | Prefix matching treats different words and names as matches. | `overlay-backend/src/memory/normalize.rs:399–402`: `let need = a.chars().count().min(b.chars().count()).min(4); need > 0 && common_prefix_len(a, b) >= need` | The rule used for source checks and search allows “компания” to be replaced by “компьютером” and Vladimir to match Vladislav. Word-order and number checks do not prevent this; the diminutive-name test confirms intentionally approximate search, not the correctness of these false matches. |
| wave1_worker2_memory#5 | P2 | Allowed omissions and text truncation can change meaning. | `overlay-backend/src/memory/normalize.rs:410–418`: `match src_words[from..].iter().position(\ | s\ | words_match(w, s)) { Some(off) => from += off + 1, None => return false, }` | “Production is stable and the test environment is up” can become “production is up” while passing order, negation-count, and number checks, and truncation in context and Summary can remove an important qualification. Q/A candidates keep complete answers without a maximum length, but distortion of every long answer is not established and the existing test only prevents word reordering. |
| wave1_worker3_config#1 | P2 | Reading credentials can change which data directory is selected. | `overlay-backend/src/credentials.rs:143–144`: `.join("suflyor"); ensure_dir_permissions(&dir)?;` | Reading credentials creates the brand directory, causing the resolver to stop selecting the legacy directory. Normal startup migrates first, but if migration fails, old data becomes inaccessible through the resolver without being deleted. |
| wave1_worker3_config#2 | P2 | `mask_host` leaves URL tokens and some address forms visible. | `overlay-backend/src/config.rs:1927`: `format!("{scheme}***{port}{path}")` | Query strings and fragments are retained verbatim, and extra leading slashes can leave the address in the retained remainder. The function serves UI previews and export redaction; additional IPv4 masking in exports does not hide arbitrary query tokens. |
| wave1_worker3_config#7 | P2 | Updating one credential can overwrite other recoverable credentials. | `overlay-backend/src/credentials.rs:155`: `serde_json::from_slice(&bytes).unwrap_or_default()` | An unreadable or damaged map silently becomes empty before a slot is written, and there is no lock across reading and writing; the shared temporary file also allows a race. Current UI callbacks are synchronous, so concurrent UI and background writers are not established, but the API does not protect concurrent calls. |
| wave2_worker1_audio#1 | P2 | Audio resampling discards fractional progress and leftover samples between chunks. | `overlay-backend/src/audio.rs:807`: `let out_len = (input.len() as f64 / ratio).floor() as usize;` | Both implementations lose fractional progress and leftovers, the 3:1 branch processes only complete triples, and averaging does not fully filter frequencies that would distort resampled audio. WSOLA exists only in playback and tests do not cover successive chunks with non-integer conversion lengths, so the degree of speech-recognition degradation has not been established by running it. |
| wave2_worker1_audio#3 | P2 | Audio capture does not recover when events and notifications disappear. | `overlay-backend/src/audio.rs:410–422`: `if event.wait_for_event(250).is_err() { … continue; }` | Without events or notifications, the main thread neither reads the client nor starts recovery, and heartbeat does not change this, although stop is still checked. RouteWatcher and read-error handling protect normal live capture when signals arrive, but push-to-talk ignores read errors and has no watcher; a particular Bluetooth driver's behavior requires a live test. |
| wave2_worker1_audio#8 | P1 | Stopping or recovering capture discards the last incomplete audio chunk. | `overlay-backend/src/audio.rs:447–449,485–487`: `if f32_buf.len() >= chunk_samples_target { … f32_buf.clear(); … } … let _ = client.stop_stream(); … Ok(CaptureExit::Stopped)` | Windows and macOS do not send the accumulated incomplete chunk or drain the native buffer on stop or recovery, so normal recording completion can lose the end of speech without a guaranteed 200 ms limit. WAV padding is budget-limited, speech recognition keeps its own timestamps, and diarization warns about substantially shortened WAV files, but none restores the lost ending. |
| wave2_worker2_stt#1 | P2 | The speech-recognition queue can hold an unlimited number of tasks and their audio. | `overlay-backend/src/stt.rs:513–519`: `tokio::spawn(async move {` … `let _permit = match sem.acquire_owned().await {` | Both branches create tasks holding PCM before acquiring permission, so six active workers and limited voice-detection buffers do not limit waiting tasks; result delivery also holds permission, and `transcribe_once` is outside this limit. Memory can grow during sustained delays, but gigabyte estimates were not measured, a slow UI need not delay the separate event consumer, and closing the semaphore is not an implemented stop path here. |
| wave2_worker4_local_ai#1 | P2 | An unrelated HTTP server on port 8080 can be accepted as the model server. | `overlay-backend/src/local_ai.rs:915`: `&["-s", "-o", dev_null(), "--max-time", "2", url],` | HTTP 404 and 503 count as reachable, allowing an early return without checking ownership, model, or answer generation; `ensure_servers_for_route` similarly skips startup. Installation and restart have stricter checks, but an already responding unrelated server never reaches them. |
| wave2_worker4_local_ai#2 | P2 | Engine verification can accept an unrelated response on port 8077. | `overlay-backend/src/local_ai.rs:1761`: `let _ = stop_listener_on_port(ENGINE_VERIFY_PORT, root);` | Failure to free the port is ignored, and readiness accepts a successful curl exit without checking HTTP status, model, or whether the child process is alive, allowing an update replacement. A file that cannot launch returns `false`, so false success requires a process that starts but does not provide a working server. |
| wave2_worker4_local_ai#5 | P2 | Some model launch paths accept files without checking their content hash. | `overlay-backend/src/local_ai/model_state.rs:402–406`: `ManagedModel::Fallback12B => pick_llama_gguf(` … `file_has_expected_size(&llama_dir.join(GEMMA_FILE), GEMMA_SIZE),` | The 12B and legacy 4B models are selected by size, and the projector by size and build compatibility, which cannot detect same-size content damage. Installation hashes and the metadata-cached 26B hash check reduce exposure but do not protect these launch paths, and the old 4B size is explicitly exempt from the download hash check. |
| wave2_worker4_local_ai#6 | P2 | Binary archives are extracted without a content hash or signature check. | `overlay-backend/src/local_ai.rs:2466–2467`: `curl_resumable(url, &zip, size, label, cancel, on)?;` / `extract_zip(&zip, dest_dir)?;` | Downloads may exceed the expected size, and curl follows redirects without a separate final-host restriction before extraction. Three allowed initial GitHub hosts, HTTPS, and extraction path checks provide protection but do not establish executable-content integrity; source or redirect compromise is an unusual condition, not a proven leak. |
| wave2_worker4_local_ai#7 | P2 | Installed model files can be reused without detecting local damage or replacement. | `overlay-backend/src/local_ai.rs:561`: `verify_sha256(&whisper_dest, WHISPER_SHA256, "Whisper model")?;` | Whisper, the 12B projector, and GigaAM use `/main/` URLs, but pinned installation hashes prevent silently accepting upstream changes. After installation, Whisper checks existence, the projector checks size, and `GigaAMModel::load` has no own hash check, leaving local damage or replacement undetected at these points. |
| wave2_worker4_local_ai#11 | P2 | Whisper readiness accepts HTTP responses without verifying the intended server or model. | `overlay-backend/src/local_ai.rs:2027`: `if want_whisper && !is_reachable(&format!("{WHISPER_BASE_URL}/models")) {` | Boot skips Whisper startup after any HTTP response on port 8081, while installation readiness accepts HTTP errors without checking process identity, a live child, or the model. Installation stops if the port cannot be safely freed, ruling out an ignored stop error there but not weak readiness or boot's trust in an unrelated listener. |
| wave3_worker1_bridge#3 | P2 | The session-generation check does not protect the subsequent updates from a session change. | `slint-experiment/src/slint_session.rs:1283–1286`: `if lock(&rt).session_gen != session_gen {` … `return;` | Stop/Start between the unlocked check and later write lets an old result change the new session, and cost accounting and tile creation are likewise not protected together with the check. There is no check before the AI call, cache hits bypass it, and successful answers update health before it. |
| wave3_worker2_window#1 | P2 | A window can be moved onscreen after capture exclusion fails. | `slint-experiment/src/bin/overlay_host/window_lifecycle.rs:176–179`: `if let Err(e) = set_stealth(hwnd, on) { diag!("[overlay-host] stealth apply failed (window stays capturable): {e}"); }` | Failure to exclude an auxiliary window from capture does not prevent its onscreen move, and the separate tile path also only logs failure. The fallback keeps a window parked when its native handle is absent, but not when capture exclusion fails for an existing handle. |
| wave3_worker2_window#3 | P2 | The panel fallback moves it onscreen without confirmed capture exclusion. | `slint-experiment/src/bin/overlay_host/bar_tray.rs:460–464`: `set_global_stealth_effective(false);` … `if stealth_supported() && global_stealth() { surface_stealth_unavailable(o); }` | After retries are exhausted, the panel appears onscreen even with stealth enabled and no confirmed capture exclusion. The warning prevents a false success indication but cannot keep its pixels out of capture; failure to obtain the native window handle is unusual. |
| wave3_worker2_window#5 | P2 | Changing window style can reveal a panel that was hidden. | `slint-experiment/src/win32.rs:393–399`: `if after == before { return Ok(()); }` … `ShowWindow(hwnd, SW_HIDE);` … `ShowWindow(hwnd, SW_SHOWNOACTIVATE);` | When style bits differ, the function shows the window regardless of previous visibility or `BAR_TRAY_HIDDEN`, and the stealth handler calls it without checking tray state. Unchanged bits avoid the issue, and successful capture exclusion before restyling limits the leak claim, but unexpected panel visibility remains a defect. |
| wave3_worker2_window#11 | P2 | The effective-stealth indicators report the panel's result rather than protection for all windows. | `slint-experiment/src/bin/overlay_host/window_lifecycle.rs:553–560`: `let effective = global_stealth_effective(); sw.set_stealth_effective(effective);` … `sw.set_diag_stealth_on(effective);` | Settings and diagnostics can indicate success while a tile remains capturable because other windows' failures are only logged. The platform constant indicates mechanism availability rather than checking the Windows version, and reading back the panel's state protects its own indication but provides no guarantee for all windows. |
| wave3_worker3_tile#1 | P2 | Old streamed results can affect a new answer or restore a closed conversation. | `slint-experiment/src/bin/overlay_host/tile_controller.rs:163–165`: `if self.my_gen == self.current.load(Ordering::SeqCst) { self.inner.emit(channel, payload); }` | The generation check is not protected together with slot replacement, and synchronous `SlintEvents` forwarding reaches a handler that takes the current slot without rechecking, allowing concurrent requests to damage a new answer. Push-to-talk is independent of `ai_task`, F9 deletes the conversation without canceling its stream and later `Done` saves it again, while a shared body-and-window lock prevents a different mismatch but not this race. |
| wave3_worker4_settings#1 | P2 | Settings does not refresh all displayed values after import or reopening. | `slint-experiment/src/bin/overlay_host/settings_controller.rs:180–186`: `win.set_coaching_debrief(snap.post_meeting_debrief_enabled);` … `win.set_trigger_keywords_input(SharedString::from(snap.trigger_keywords.as_str()));` | Coaching, Auto-tiles, and retention are initialized only when the window is created, and import refreshes only the values handled by `populate_token_status`, leaving context and profiles unchanged. Reopening does refresh profiles, but not the listed switches. |
| wave3_worker4_settings#2 | P2 | Reopening Settings clears installation-running flags while background work continues. | `slint-experiment/src/bin/overlay_host/settings_controller.rs:1853–1857`: `win.set_tts_installing(false);` … `win.set_tera_installing(false);` | Reopening resets TTS, Tera, OCR, diarization, updater, and Components flags without stopping their threads, and TTS's duplicate-start protection depends on that flag. GigaAM preserves state through a guard, and Tera generations reject old callbacks, but these do not prevent the reset and another start. |
| wave3_worker4_settings#3 | P2 | An old model-list response can overwrite a newer list and selection. | `slint-experiment/src/bin/overlay_host/settings_ai.rs:479–484`: `let _ = slint::invoke_from_event_loop(move || {` … `let mut list = models;` | Overlapping requests can finish out of order because the callback checks only that the window exists, not request generation or the current endpoint and model. The callback itself does not save configuration. |
| wave3_worker4_settings#5 | P2 | Failed saves leave changed in-memory configuration without applying the matching runtime settings. | `slint-experiment/src/bin/overlay_host/settings_ai.rs:730–737`: `c.ai_prompt_cache = on;` / `if let Err(e) = overlay_backend::config::save(&c) {` … `return;` … `overlay_backend::ai::set_prompt_cache(on);` | On a save error, `SharedConfig` retains changes while runtime application is skipped, causing prompt-cache state to differ between memory, the static setting, and disk. Speech recognition locally compensates through `update_cloud_model` and restoring the selection, but that does not protect the other checked handlers. |
| wave3_worker4_settings#6 | P2 | Save failures can leave the UI, runtime, and disk with different settings. | `slint-experiment/src/bin/overlay_host/settings_controller.rs:425–434`: `st.stealth = on;` … `set_global_stealth(on);` … `c.stealth_enabled = on;` / `let _ = config::save(&c);` | Language and monitor changes apply before saving, stealth ignores save errors, and TTS voice or engine changes skip runtime application when saving fails. The defect requires a write failure; `stealth_effective` separately reports actual capture exclusion and does not mistake intent for successful protection. |
| wave3_worker4_settings#10 | P3 | Saving an empty value cannot remove either stored API key. | `slint-experiment/src/bin/overlay_host/settings_ai.rs:548–552`: `let trimmed = new_value.trim().to_string();` / `if trimmed.is_empty() {` / `eprintln!("[overlay-host] ai_bearer save skipped: empty input");` / `return;` | Both handlers reject empty values, and Settings has no separate deletion action for these keys. The field is intended for a new key and clears after Save while status still indicates a stored secret, so the claim that the UI shows “unset” is incorrect. |
| wave4_worker1_privacy#1 | P2 | Home-path redaction misses alternative path forms and standalone usernames. | `slint-experiment/src/bin/overlay_host/diagnostics.rs:216–219`: `let r = redact_home_in(s, home);` / `let r = redact_home_in(&r, &home.replace('\\', "\\\\"));` / `redact_home_in(&r, &home.replace('\\', "/"))` | Export replaces only the full home path in three forms, not usernames separately, short names, or mixed separators. It checks `USERPROFILE`, `HOME`, and `dirs::home_dir()` without ASCII case sensitivity, so a leak requires an alternative path or name representation in the original log. |
| wave4_worker1_privacy#2 | P2 | URL redaction leaves query secrets and some address forms visible. | `slint-experiment/src/bin/overlay_host/diagnostics.rs:127–130`: `[hay.find("http://"), hay.find("https://")].into_iter().flatten().min()` | Queries and fragments remain, while other schemes, standalone DNS names, and IPv6 addresses bypass URL masking, and later passes do not remove arbitrary secrets such as `token=secret123`. HTTP(S) user credentials, including mixed-case schemes, and standalone IPv4 addresses are protected; an actual leak depends on such data appearing in the log. |
| wave4_worker1_privacy#3 | P2 | Secret redaction recognizes only a limited set of token formats. | `slint-experiment/src/bin/overlay_host/diagnostics.rs:150–154`: `if rest.starts_with("Bearer ") {` / `rest = &rest[7..];` / `let tok_len = rest.find(char::is_whitespace).unwrap_or(rest.len());` | Different case, a tab, or a double space leaves arbitrary bearer tokens visible, and GitHub or Hugging Face prefixes and Basic authentication are not handled. The `sk-` branch covers `sk-ant-…`, `gsk_` has no preceding-character check, and the cited read-aloud sites log character counts rather than text, so secret presence in an exported log is not established. |
| wave4_worker2_installers#2 | P2 | Files can be replaced between verification and use because those operations rely on paths. | `overlay-backend/src/ocr_install.rs:60–63`: `verify_sha256(&tarball, BUNDLE_SHA256, "OCR")?; … extract_tar_bz2(&tarball, &root)` | Verification and use do not retain a protected open file; TeraTTS similarly checks `.part` before separately renaming it, and installed model files, including the sidecar, are checked only by size. Hash checks and atomic publication protect against damaged downloads, but not concurrent replacement by a process with write access, which is an unusual condition rather than proven privilege escalation. |
| wave4_worker3_cicd#1.1 | P2 | The local gate treats embedded Markdown inputs as documentation and skips Cargo checks. | `scripts/git-gate-native.ps1:74–76`: `$_ -notmatch '(^ | /)[^/]+\.(md | html | txt)$'` | Changes to embedded Markdown can pass the local push classification without Cargo. GitHub's classifier separately excludes `overlay-backend/knowledge/*`, and `.html` and `.txt` files outside `docs/` also fall outside its documentation-only rules. |
| wave4_worker3_cicd#1.4 | P2 | The local gate's fallback checks only the last commit rather than the pushed range. | `scripts/git-gate-native.ps1:43–45`: `& git.exe rev-parse --verify $Base *> $null` … `if ($LASTEXITCODE -ne 0) { $Base = 'HEAD~1' }` … `$diffArguments = @("$Base...HEAD")` | When the base reference is missing in ordinary linear history, a final documentation commit can hide an earlier Rust commit because the hook does not pass the actual base of the pushed references. GitHub independently classifies its own range. |
| wave4_worker3_cicd#1.5 | P2 | Git-quoted filenames can prevent the local gate from recognizing a Rust package. | `scripts/git-gate-native.ps1:55,60`: `$changedInput = @(Invoke-Git (@('diff') + $diffArguments + @('--name-only', '--diff-filter=ACMRD')))` … `ForEach-Object { $_.Replace('\', '/') }` | Quoted or escaped Git filenames are not decoded, so a leading quote prevents package-prefix recognition and can cause Cargo checks to be skipped. Ordinary spaces alone do not cause this, and GitHub's classifier uses NUL separators. |
| wave4_worker3_cicd#3.2 | P2 | The CI gate trusts a classifier that the pull request can modify. | `.github/workflows/ci.yml:53–55`: `result="$(bash .github/scripts/is-docs-only.sh "$BASE_SHA" "$HEAD_SHA")"` … `true)  echo "rust=false" >> "$GITHUB_OUTPUT" ;;` | Checkout supplies the classifier from the tree being checked, so replacing it with output `true` skips Rust and satisfies the gate, which does not depend on validate or macos. Classification-error checks do not verify the result's honesty, and whether merging is possible depends on branch protection settings not established by the source. |
| wave2_worker3_tts#1 | P2 | A read-aloud request has no size limit on either engine. | `overlay-backend/src/tts.rs:1256–1259`: `let b64 = base64::engine::general_purpose::STANDARD.encode(&spoken);` … `self.send_tera_speak(&format!("SPEAK {b64}"), spoken.chars().count())` | The whole text is encoded and sent as one line and split only after decoding; the command, job and PCM queues are unbounded as well. It needs a very large selection to matter. |
