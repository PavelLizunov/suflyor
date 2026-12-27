"""Keep RustSec coverage for the local zbus backport after cargo-deny runs."""

import json
import os
from pathlib import Path
import subprocess


ROOT = Path(__file__).resolve().parents[2]


def check(packages, cargo_home):
    zbus = [p for p in packages if p["name"] == "zbus"]
    if len(zbus) != 1 or zbus[0]["version"] != "5.19.0" or zbus[0]["source"] is not None:
        raise SystemExit("Expected only the reviewed zbus 5.19.0 backport")
    if Path(zbus[0]["manifest_path"]).resolve() != ROOT / "vendor/zbus/Cargo.toml":
        raise SystemExit("Unexpected zbus source")

    # cargo-deny filters out path dependencies. Require review even if a new
    # advisory only affects other versions. Fail closed if the database moves.
    reports = {p.stem for p in cargo_home.glob("advisory-dbs/*/crates/zbus/RUSTSEC-*.md")}
    if reports != {"RUSTSEC-2026-0724"}:
        raise SystemExit(f"Review zbus backport against RustSec. Found {sorted(reports)}")
    print("Reviewed zbus backport selected. No new zbus advisories.")


if __name__ == "__main__":
    metadata = subprocess.check_output([
        "cargo", "metadata", "--locked", "--format-version", "1",
        "--manifest-path", "slint-experiment/Cargo.toml",
    ], cwd=ROOT)
    check(json.loads(metadata)["packages"], Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")))
