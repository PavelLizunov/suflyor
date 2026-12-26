# Ninitux AI retry and test isolation

After a 503 and an unsuccessful status probe, or a probe with no replacement model, a valid reply to the normal retry must restore availability. Only the request that published a status can carry its returned generation. A newer check or route always wins.

Keep the existing transient delay, permanent-error rules, one immediate retry for a different available model and no same-model replay of a stream. Use synthetic status and reply fixtures. Cover unavailable, unchanged, replacement and superseded results. Serialize tests that consult live state, then run the backend suite in parallel and the release gates on the exact revision.

A confirmed live model must not make an edited saved route look unchanged to a pending check. Verify both text and screenshot routing.
