# First microphone recording on Linux

Pilot baseline d01f3e51, main comparisons on 49e2028d with the shared
GigaAM startup cache. Use disposable homes, a virtual 16 kHz mono input,
the actual remote-ui shell API and a separate native Slint QA build.
Compare the idle bar, press, first PCM, recording state and release with
the same data, geometry, locale and simulated device. Record elapsed time
through the first exact question and the visible answer tile. Keep captures
outside Git under the private first-action evidence directory.

The early icon preceded captured audio. A minimal lead-in lost 384 bytes
at the start of a reference question. The remaining voice samples were
identical. Preserve the pinned-device path, release and cancellation.
Do not change question segmentation or the handling of unfinished questions.

## Baseline checks

The Omarchy plugin on d01f3e51 preserved an explicitly stopped state
twice. Restart and exit worked on both openings. After exit the socket
path could remain, but the process group was empty, the kernel no longer
listed a listening socket and a new connection was refused.

Native Slint on 49e2028d at scale 1, 1280 × 64, had the same microphone
control bounds as d01f3e51. The Russian button at (366, 8) measured
100 × 22 while idle and 116 × 22 during a hold. The English button at
(315, 8) measured 65 × 22 and 81 × 22. Release restored the idle size.
Both bars were operated with a pointer. The complete question and a
unique response appeared in one tile. The same 9 px clipping of the
Russian exit button after opening the tile is tracked in D-248.

The early recording indicator is D-249. A trial on 49e2028d that waited
for an audio sample from the selected input produced no recording signal
for a missing device or any of eight immediate releases. On both tested
inputs the next normal hold delivered the entire reference utterance.
This result concerns the recording state. The change alone did not
reliably reduce time to the first reply.

The test on the 49e2028d plugin included an unavailable input, then
four quick taps followed by a normal question on each of a pinned input
and the default input. All nine cases without a real recording reported
the microphone as active. Only the two normal questions were submitted.

At 49e2028d the separate raw receiver lost 4.5 to 12 ms of system
sound and 8.25 to 15.75 ms of microphone sound. All twelve recordings
began late. Compare the shared indicator with the mic-only repair,
including immediate playback on both inputs.

The managed Gemma control is D-250. The local process returned a 503
for an already transcribed question, then finished loading. Check a
second run that waits for readiness before speaking. In the repaired
case speak immediately, keep the same session and route, and verify
the final answer and clean shutdown. Do not retry the submitted request.
