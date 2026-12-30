# Time to the first useful answer

The original experiment used d01f3e51bf5b5b6fed9cd3589b393dcc0641018f.
The 0.43.0-rc.2 preview keeps the experimental path opt-in. See the
[release notes](release-notes-v0.43.0-rc.2.md) for eligibility and rollback.
Keep existing tile selection, routing, models, startup and profile data intact.

## Measurement

- Replay identical recordings with their pauses through capture, segmentation,
  recognition, detection, context, inference and display. Use pairs whose final
  condition changes the answer. Count from the last sound to the first useful
  phrase in a rendered frame. Exclude headings, repeated questions, filler and
  unfinished negations. Count wrong or missing answers separately.
- Keep timestamps for audio and frames. Use speech_end_ts_ms, model statistics
  and SUFLYOR_QA_TRANSCRIPT to isolate stages. Check follow-ups, interruptions,
  language switches, numerical corrections, pauses, withdrawals, late results,
  stop and session replacement.
- Compare normal processing, preparation without a prediction, and private
  local preparation during a pause. Preserve the 800 ms silence gate and
  forced segment boundaries. Reject unconfirmed work before output, history,
  memory, caching or speech. Never use paid or cloud services for drafts.
- For held-out recordings, report typical and worst delays, first-phrase
  accuracy, errors, request count, CPU and GPU memory, including CPU-only
  runs. Check whether preparation slows recognition or the next question.
  Keep an immediate way to disable it. Compare independent review findings
  with the measurements before extending the default behavior.
- Base eligibility on recognizer capabilities, verified local ownership and
  streaming support. Compare multiple models under the same conditions.
  Serialize shared machine workloads with the existing heavy-job lock,
  save intermediate results and verify the exact candidate.

## Approach

Reuse the session audio buffer, local recognizer, Slint host and existing
prompt warm-up. Keep one-shot transcription and read-aloud independent.
Use isolated audio devices and compositor frames for end-to-end timing.
