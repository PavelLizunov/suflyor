# Choose a destination for a ready queue question

On 49e2028d, the hybrid detector can recognize a complete question such as
“Where is the bus stop?” without consulting the two open conversations about
bus and tram routes. It offers a new conversation even when one already fits.

Extend the existing local T-Decision target request for a single ready queue
question. Use the original window, normalized terms and current candidate
order. Keep the hybrid decision about readiness and intent. Reuse a target
already requested from the model. An uncertain match below 0.55 must not
attach to a conversation or suppress the question. Keep an explicit new
topic separate. Never apply a shared guess to multiple questions.

Keep the configured model, rules-only behavior, forced cuts, review queue,
pause cancellation, session invalidation and automatic answer policy intact.
Automatic delivery consumes only text and must not pay for an unused lookup.
On an optional lookup failure keep the ready question available. Recheck
the conversation identity on publication and selection.

Verify with the existing routing and pause fixtures, the same 45 synthetic
working pairs, and a live queue replay with a local model. Check calls,
wrong attachments, readiness, cancellation and stale tile identities.
Compare any regressions with the existing safeguards for explicit topic
changes and ties. Run the targeted native gate and verify the merged tree.
No model download, interface redesign or release is part of the change.
