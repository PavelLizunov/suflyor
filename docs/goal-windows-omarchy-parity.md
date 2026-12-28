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

- Show the model list ahead of connection forms. Default to installed answer models.
  Offer separate server and download views, text search and a clear action. Preserve access to an active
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

## Approved follow-up — model sources and one connection form

Windows Settings should answer two questions at first glance: which model is
answering now, and where it runs. Show the active model and its source first.
Offer models on this computer, models on another computer/server, and cloud
services. Keep storage paths and engine configuration under advanced settings.

- Build rows from a shared Rust inventory. Read supported installed run
  configurations, usable GGUF files in the user's selected model directory,
  and each connected server's advertised IDs. Identify a row by source and
  exact model ID (or file identity), so equal names on two machines stay
  distinct. Discover again when opening the catalogue or changing the model
  directory, and offer Refresh. Keep a working manual ID across refreshes.
- Take downloadable Strata options from the supported version's upstream
  catalogue and hardware-fit data. Inspect the machine-readable interface of
  the shipped Strata version before integrating it. Cache the last successfully
  read catalogue and label unavailable sources. Offer an install action only
  where the installed engine can actually fetch and run that variant. Preserve
  existing working files, supported bundled downloads, progress and Cancel.
  Render all rows with one Slint component.
- Edit the OpenAI-compatible address, optional token and model as a single
  draft. Accept a base address or a trailing /models or /chat/completions and
  preserve any custom prefix. Load IDs from that draft, clear the previously
  advertised list when the address or token changes, and ignore stale replies.
  A saved key belongs to its endpoint. Keep a freshly typed key with its new
  address, mask it and distinguish entered, saved and missing states.
- Save on a verified answer from the selected model. Preserve the last
  working route and the retryable draft on authentication, network, model or
  persistence errors. Put a short, translated message on its own line below
  the action; keep details bounded, free of keys and independently scrollable
  if needed.
- Verify on Windows 10 in EN and RU. Cover 401, 404, 429, a long error, a
  failed save and a retry at 480/600/720 px; compare button bounds, usable
  fields and real scrolling. Exercise token-first and URL-first entry, a full
  models URL, reversed list responses, a manual ID and Settings reopen. Add a
  model to the configured folder and to a running fixture server, then verify
  both appear without a client update. Also check offline inventory and a
  removed model, with the current route and in-flight download preserved.

## Follow-up for D-225 — choosing a model

Verdict: Extend — reuse the checked disk inventory, existing editable server
connection, Slint rows and Omarchy settings controls. A collapsed mixed
list would still misidentify files and services. No new model manager,
dependency, automatic downloads or change to saved preferences is needed.

- Start with the current model, its source and status. Show disk models,
  server choices and downloads separately. Keep the direct Ninitux setup
  available. Move engine names, folders, benchmarks and tuning out of the
  default Omarchy view. Show progress and Cancel even under a filter.
- A speech, diarization or question detection asset is never an answer
  model. Keep distinct real files, including two packs of the same family.
  Never infer an installed model from a server ID, an access challenge,
  an external engine template, a projector or a catalogue entry.
- Keep server aliases in their own selection flow. Distinguish addresses,
  preserve a manually saved ID when a server is offline and allow editing
  the saved connection. A generic authentication challenge alone does
  not identify a model server. Manual connections remain possible.
- Search, refresh and navigation must preserve the applied text and image
  routes. Do not auto-apply a server on discovery or after a failed test.
  Exercise the small/empty, long and filtered states in English and Russian
  in the native and remote interfaces. Check the shared disk and auth
  filtering for the separate macOS picker as well.
