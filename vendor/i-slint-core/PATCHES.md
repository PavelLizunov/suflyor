# Local Slint calendar dependency patch

This directory preserves the published `i-slint-core` 1.17.1 crate, downloaded
from <https://static.crates.io/crates/i-slint-core/i-slint-core-1.17.1.crate>.
Archive SHA-256: `4e407dc2bd5385dcbdd9c1cf927213d2e4bacda667545abf8839c60f8290f754`.
The registry metadata, generated Cargo.lock and original (workspace) manifest
are omitted. License texts are copied from Slint's matching `v1.17.1` tag;
source copyright and SPDX headers are retained. The license choice is unchanged.

## Intentional changes

- The normalized Cargo.toml replaces the unconditional `chrono 0.4` dependency
  with Jiff 1.0.3, disabling defaults and retaining allocation-only support.
  Slint's `std` feature enables the local timezone database, platform timezone
  discovery and the JavaScript clock. No widget, FFI, renderer or other source
  is changed.
- `date_time.rs` uses Jiff's Gregorian date and strftime implementation.
  A small adapter retains Chrono's `%x`/`%D`/`%F`/`%v` aliases, bare century/year formatting
  and two-digit year pivot (69 means 2069). Invalid dates/formats return the
  existing empty/None/zero result rather than panic. The no_std today sentinel
  remains unchanged. The host's `calendar_dependency_tests` exercise this API.

This removes the actual `chrono` dependency, covered by unmaintained advisory
[RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543.html).
It does not rename Chrono, suppress an advisory or relax source/license policy.
Slint stays at its existing 1.17.1 ABI/version; this is a maintained downstream
source patch, not a claim that upstream released it.

## Compatibility boundary and maintenance

Suflyor has no calls to Slint's calendar/date builtins in its UI or Rust source.
The supported native application targets remain Windows and macOS. The retained
helpers cover Gregorian dates from year -9999 through 9999; dates beyond that
range are rejected. Chrono accepted -262143 through 262142. This limitation is
explicit and must be reconsidered before adding a product date/calendar feature
requiring extended years. It must not be described as full Chrono compatibility.
The date parser accepts a single representation of each date field. Repeated
fields, century-only or mixed full/century/two-digit years, and redundant month/day, ordinal or
week representations return None, even when their values happen to agree.
Jiff otherwise overwrites fields; rejecting them prevents silent wrong dates.
Ordinary date, ordinal and ISO-week formats remain supported. Jiff's long-name
parsers are stricter than Chrono's (%A/%B do not accept short names); %c and %+
parsing are unsupported. Explicit padding variants for BCE year/century fields
are Jiff's dialect, not full Chrono emulation. System-local today uses Jiff's
platform mapping; custom Windows zones absent from CLDR fall back to UTC.
Before adding a product calendar feature, qualify its formats and timezone needs.
Framework native/no_std compilation and product runtime checks are required.

Jiff 1.0.3 source archive SHA-256:
`107f2e89536b6818514025f6787b0d94d819e54fe3b40365275fc753de485b3f`.
Jiff is licensed MIT OR Unlicense and is consumed from crates.io normally.

Remove this patch when a published Slint release removes its unconditional
unmaintained dependency; compare that release's date behavior and run the
calendar, native and live UI checks before returning to the registry source.
