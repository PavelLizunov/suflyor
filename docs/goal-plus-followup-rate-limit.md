# Tile continuation and provider throttling

Follow-up to the questions queue work in PR #371. Keep the existing first
request and Fast routing for `+`. After a successful ordinary `+`, use its
actual messages and answer to seed the existing in-tile text continuation.
Empty, unconfigured, and failed initial tiles do not offer a conversation.

An HTTP 429 in the direct AI HTTP client ends the current ask without fallback
or retry. Preserve a valid `Retry-After` as an optional delay, not raw headers or
an error body. Show a distinct, localized message; keep the last answer and the
typed question in the tile when a continuation is throttled. An HTTP speech
request reports a speech failure, not an AI failure. A Whisper connectivity
probe treats 404/405 as reachable without a models route, but does not treat 429
as success. Reuse existing conversation state and the `httpdate` package already
in the lockfile; no new provider layer.

Acceptance: replay a synthetic session with a loopback provider. Verify normal
and Fast `+` keep a typed turn in the same tile, a throttled AI or speech request
is sent once, UI text distinguishes throttling from offline, and a missing or
malformed header offers no invented wait. Use matching Slint MCP captures.

Out of scope: hybrid routing, prompt budgets, shared endpoint cooldowns, billing
policy, changes to the subscription gateway, live provider or user-profile
changes, and release publication.
