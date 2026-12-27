# D-Bus header compatibility for zbus 5.19.0

This is the library from the [published 5.19.0 archive](https://static.crates.io/crates/zbus/zbus-5.19.0.crate).
Its SHA-256 is `5db4be7c075cb421e4b7ee645541604239bd243ba7c357511f4ff3a74b555907`.
The MIT license, README and Rust sources are retained. The normalized manifest
omits separate examples, integration tests and benchmarks and disables doctests
that require the upstream book. The upstream lockfile and registry metadata
are omitted. The application locks all dependencies.

## Changes

Slint 1.19.1, AccessKit, AT-SPI and ksni still require zbus 5. The fix for
[RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724.html)
first shipped in 6.9.0. The 6.x wire format implementation differs from 5.x.
This backport applies [the upstream header rules](https://github.com/z-galaxy/zbus/pull/2251)
to the 5.x Serde decoder.

- `src/message/field_code.rs` distinguishes the reserved zero code from future codes.
- `src/message/fields.rs` visits each field's code before its value. Unknown
  extensions are consumed with Serde's `IgnoredAny`. Known fields still use
  the original type and name checks. Code zero is rejected.
- `src/message/header.rs` decodes the flags byte with `from_bits_truncate`,
  preserving recognized bits while ignoring reserved ones. Unlike the 6.x
  flag type, the 5.x type cannot store unrecognized bits.

The Linux platform tests exercise the actual decoder on typed headers in
both byte orders, including nested extensions, known flags, reserved codes
and invalid values. Run them with
`cargo test --locked --manifest-path slint-experiment/Cargo.toml --no-default-features --features ui-mcp --test linux_platform dbus_`.

## Maintenance

cargo-deny does not apply crates.io advisories to local path dependencies.
The security workflow checks the resolved source and requires review of any
new zbus advisory in the RustSec database fetched by cargo-deny. The project
advisory policy has no exception for this issue. Remove the local patch and
its CI guard when all consumers can use a fixed registry release. Update
the Linux test dependency and rerun the decoder tests during that migration.
