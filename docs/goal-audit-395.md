# Apply the findings of review 395

## Intent and invariants

Use the implementation at `1b862182` as the reference for the 26–27 December audit.
Apply supported changes by component and preserve working entry points, existing
exports and platform-specific behavior. The audit combines duplicate observations
and includes defenses of code that should stay. A matching line alone does not
establish that an old observation still applies.

## Behavior

- The system channel switch controls delivery to the recorder and recognizer.
  Device availability and the user's selection are distinct.
- Archive confirmations identify a specific meeting and action. A list refresh
  cannot redirect a confirmation to another meeting.
- An unrelated settings file leaves disk and memory unchanged. A successful
  import updates reused controls.
- Cancellation stops new work. Tests use synthetic data and exercise the
  production conditions that decide CI results.
- Remove unused copies only after checking active coverage and build inputs.
  Keep external interfaces and independent process boundaries intact.

## Acceptance

- Cover the changed behavior and failure paths with regression tests.
- Compare the applicable surfaces in English and Russian on the same platform.
- Run the targeted native checks against the actual revision.
- Track work using the original group IDs. Distinguish remaining hypotheses,
  preserved contracts and superseded findings from implemented changes.
