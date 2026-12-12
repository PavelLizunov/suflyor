"""Check a published RC against an independently supplied BUILD.json digest."""

import hashlib
import json
import os
import re
import subprocess
from urllib.request import urlopen


def verify(raw, digest, tag, commit, tree):
    if hashlib.sha256(raw).hexdigest() != digest:
        raise ValueError("Unexpected BUILD.json digest")
    data = json.loads(raw)
    if (data["version"], data["commit"], data["tree"]) != (tag[1:], commit, tree):
        raise ValueError("BUILD.json belongs to another revision")
    expected = {
        "suflyor-slint-setup.exe": "windows",
        f"Suflyor-{tag[1:]}-macos-arm64.dmg": "macos",
        f"suflyor-{tag[1:]}-omarchy-linux-x86_64.tar.zst": "omarchy",
    }
    checks = {}
    for item in data["assets"]:
        platform = expected.pop(item["name"], None)
        if platform is None or not re.fullmatch("[0-9a-f]{64}", item["sha256"]):
            raise ValueError("Invalid or duplicate RC asset")
        checks[platform] = item["sha256"]
    if expected:
        raise ValueError("Missing RC asset")
    return checks


def main():
    tag = os.environ["RC_TAG"]
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+-rc\.[0-9]+", tag):
        raise ValueError("Expected an RC tag")
    commit, tree = subprocess.check_output(
        ["git", "rev-parse", f"refs/tags/{tag}^{{commit}}", f"refs/tags/{tag}^{{tree}}"],
        text=True,
    ).splitlines()
    url = f"{os.environ['GITHUB_SERVER_URL']}/{os.environ['GITHUB_REPOSITORY']}"
    with urlopen(f"{url}/releases/download/{tag}/BUILD.json", timeout=30) as response:
        checks = verify(response.read(1024 * 1024), os.environ["BUILD_SHA256"], tag, commit, tree)
    print(f"Verified {tag} at {commit}")
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        print(f"commit={commit}", f"tree={tree}", sep="\n", file=output)
        for platform, digest in checks.items():
            print(f"{platform}={digest}", file=output)


if __name__ == "__main__":
    main()
