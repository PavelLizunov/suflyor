# Guided local setup and call preparation

## 1. Intent and invariants

- Guide a first-time user from a new install to a verified local answer.
- Select Strata first for supported hardware. Reuse an already configured local server when it answers.
- Use the speed profile from Strata 0.2.23. The target CUDA configurations are 8 GiB VRAM with 32 GiB RAM and 16 GiB VRAM with 64 GiB RAM.
- The CUDA builds are Inkling 2 Mini SQ-10 and SQ-15 respectively. The desktop speed estimator selects SQ-10 on supported discrete AMD GPUs at both target sizes because HIP keeps the KV cache in VRAM. Start at 8K context, one request, text only, thinking disabled.
- A CPU-only machine with an unsupported GPU gets a remote Strata connection option. Estimates of residency and free disk are separate from a successful model reply.
- The online setup assistant authenticates through the owner's vpnctl gateway. The model provider credential stays on the gateway.
- A call profile starts from the user's description and stays editable until they choose to use it.

## 2. Interface and data contract

- POST /api/v1/assistant/suflyor with the same device or subscription headers as VPNRouter. Revalidate the enabled account on each request.
- Setup request fields are schema (1), locale (en or ru), task (setup), ram_gib, vram_gib and choices.
- Choices are an ordered array of 1–4 distinct available IDs drawn from use_installed, strata_sq10, strata_sq15 and connect_server. Memory is an integer in 0–4096 GiB; zero means unknown.
- Return schema and result containing choice. Accept only one of the offered actions. Recheck eligibility in the client before applying.
- Profile request fields are schema, locale, task (profile), and description (1–768 UTF-8 bytes). Only a description submitted by the user goes to the gateway.
- Return schema and result containing name (1–96 UTF-8 bytes) and context (1–1536 UTF-8 bytes). Preserve existing saved profiles until the user applies a draft.
- Both assistant tasks use the owner's OpenCode Go subscription, with the same DeepSeek V4.1 Flash model as VPNRouter. The gateway makes one completion request. The client uses vpnctl subscription or device credentials and receives the retry interval when Go throttles a request.
- Reuse vpnctl's no-store, authentication, quota and bounded response contracts. Keep model downloads and configuration changes in the local app.
- Distinguish an inaccessible gateway, expired access, insufficient disk, unsupported hardware and a failed model probe.

## 3. Verification checklist

- [ ] Check the profile selection at both target configurations against the upstream estimator and a first-answer probe where hardware permits.
- [ ] Verify authorization, Go quota handling, rejected out-of-inventory choices and valid profile generation.
- [ ] Inspect first-run and call-profile flows in RU and EN and verify that the saved profile guides the next answer.
- [ ] Check reuse of existing Strata installs, offline setup, cancellation, retries and persistence after a restart.
