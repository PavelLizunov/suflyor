# Windows model selection and server connections

## 1. Intent and invariants

Bring the searchable model list and explicit server selection from the Omarchy
checkpoint into Windows AI settings. Keep the current guided hardware checks,
managed Inkling profiles and support for existing local or external servers.

Use the Slint catalogue and filtering behaviour in `1df0ed82` and `30917aca`,
and the verified selection cases from `c2e30ef1`. Windows owns its native UI.
Model names and states come from the current backend. An existing Qwen server
must retain its reported model ID. Applying a filter cannot change the route.

## 2. Interface and data contract

- Show the model list ahead of connection forms. Offer text search, an
  installed-only filter and a clear action. Preserve access to an active
  download, progress and Cancel while filters change.
- Accept a base address or a full Chat Completions URL, including an API
  mounted at a custom prefix. Allow a manually entered bridge or local model ID.
- Opening Settings or listing a server's models leaves the applied connection
  intact. An empty configured model shows an explicit unselected state.
- Match a saved model by identifier. An unavailable saved identifier must be
  distinguishable from a currently advertised model.
- Only the latest list request for the current connection may update its
  picker, including after URL, credential or provider changes.
- On an explicit connection attempt, verify the selected endpoint and model
  with a real answer before saving. Surface a failed probe and preserve the
  previous working route. Reuse the existing guided verification path.

## 3. Verification checklist

- [ ] Reproduce an empty selection, an unavailable saved model and reversed
      response order using controlled test endpoints.
- [ ] Verify filtering while downloading, no matches, reset and cancellation.
- [ ] Exercise a valid and a failed connection and reopen Settings to confirm
      what persisted. Test an existing Qwen endpoint as well as a managed entry.
- [ ] Check the Windows 10 test image and DirectML runtime version. Compare
      the production lockfiles with current advisories and validate compatible fixes.
- [ ] Run the targeted Windows gate and exercise the exact build via Slint MCP
      in Russian and English, with before/after captures and working navigation.
