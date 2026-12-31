# Suflyor 0.43.0

## Settings and shortcuts

Open **Settings** and choose **Setup wizard** to revisit setup at any time.
You can manage a Ninitux AI subscription from Settings. Check the selected
source when choosing an answer model. A model offered for download still
needs to be installed before it can run locally.

On Omarchy, open shortcut help to see all 17 actions. Use pause when
stepping away and resume to continue in the same session.

## Recording on Omarchy

Hold the microphone or system audio control and wait for its recording
indicator before speaking. The indicator now follows the first audio samples
from that source. A silent sample counts. Releasing the control cancels a
pending indication. Audio spoken before the device opens cannot be recovered.

A press during the first 2.5 seconds can start loading GigaAM early.
A completed question can wait for the managed local model to finish starting.
Cold starts can still take time. If you cancel, change the model or switch
servers while waiting, ask again. The plugin also retries a refused startup
connection while respecting an explicit stop.

## Try early local answers

This experiment is off by default. Quit Suflyor, set
`SUFLYOR_LIVE_OVERLAP=1` in the environment of the host process and start it
again. On Omarchy the environment must reach the daemon. On Windows, use
PowerShell to start the installed host for one run:

```powershell
$env:SUFLYOR_LIVE_OVERLAP = '1'
Start-Process "$env:LOCALAPPDATA\suflyor-slint\overlay-host.exe"
Remove-Item Env:SUFLYOR_LIVE_OVERLAP
```

Use system audio, GigaAM v3 on CPU or v4 INT8, a managed local answer model,
fast automatic answers and rule-based question detection. Turn off the question
queue, answering every line and web tools. At least four logical CPUs must be
available. An external server, a cloud endpoint or a subscription cannot
receive a speculative question.

During a pause, Suflyor can start recognition and prepare a private answer.
It checks the final speech, session and request context before using the result.
A spoken correction or withdrawal can cancel pending work. Normal processing
continues when the early result cannot be used. On a busy machine, discarded
work may delay the next answer. Switching languages mid-sentence can still
lose a short follow-up. There is no guaranteed speedup.

To return to normal processing, unset the variable and restart the host.

## Windows, archive and audio

- The action bar pages through controls on narrow displays. Compact tiles keep
  the answer visible, and Settings takes focus when it opens.
- The archive loads visible rows on demand and improves transcript navigation.
  Local model discovery and routing to existing conversations have changed.
- Omarchy windows release the pointer after dragging. The plugin preserves
  reading positions across reconnects and clears them when a tile closes.
- Audio capture stops on mute, pause and session end. Archive deletion and
  settings import include additional checks.

## Installation and rollback

Use the Windows x64 installer, Apple Silicon DMG or experimental Omarchy
x86_64 archive from the same release. Compare the file with `SHA256SUMS.txt`.
Windows may warn about the unsigned installer. The Mac app is ad-hoc signed
and lacks Apple notarization. Check capture permissions after replacing it.
The Omarchy archive is unsigned. Extract it and run `./install.sh`.

Keep a copy of your profile and recordings before changing channels. To
roll back, quit the app and install the corresponding 0.42.0 package.
Both builds read Opus and legacy WAV recordings.

See the [installation guide](../README.md#install), [rollback steps](../UPGRADING.md)
and [retest checklist](retest-v0.43.0-settings.html).
