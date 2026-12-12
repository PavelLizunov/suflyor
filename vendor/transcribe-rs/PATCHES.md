# Suflyor STT dependency patch

Source: the published crates.io transcribe-rs 0.3.12 archive
(`https://static.crates.io/crates/transcribe-rs/transcribe-rs-0.3.12.crate`).
SHA-256: `96f6b5ff70237570619b5fc53f5a9bf9b8f20dd54197756328a22d0df1982b0a`.
The upstream MIT license and attribution are retained in `LICENSE`. The
vendored `Cargo.toml` is based on the published normalized manifest (with the
env_logger move below); the unused `Cargo.toml.orig` is omitted.

transcribe-rs 0.3.12 declares `env_logger = "0.10"` as a normal dependency, but
the library (`src/`, `build.rs`) never references it: only the retained
`tests/` and `examples/` call `env_logger`. env_logger 0.10 pulls `humantime`,
which RUSTSEC-2026-0542 marks unmaintained in all versions (no patched release).

The manifest moves `env_logger` from `[dependencies]` to `[dev-dependencies]`
and uses the maintained 0.11 line, whose timestamp formatting uses `jiff`.
`ort` remains `2.0.0-rc.12`.

In `src/features/mel.rs`, the GigaAM spectrogram reuses the FFT input and
scratch buffers across frames within a single utterance. Each frame overwrites
every complex input, including the imaginary part. Check this optimization
when upgrading the vendored library.

`env_logger` 0.11 retains the APIs used by the examples/tests (`init`,
`try_init`, `builder().is_test(..).try_init()`). The published binary sample
fixtures under `samples/` are omitted from this vendor tree to keep the change
reviewable; they are not needed to build the library. Fetch them from the
archive above if running the upstream tests.

This is a host-crate Cargo patch, not a security advisory exception. Remove it
when an upstream transcribe-rs release makes env_logger development-only (or
drops it), then regenerate Cargo.lock and rerun the targeted native and
supply-chain checks.
