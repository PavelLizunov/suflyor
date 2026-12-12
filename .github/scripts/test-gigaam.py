"""Run pinned CTC and RNN-T speech tests in an isolated model root."""

import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile

SAMPLE = ("https://raw.githubusercontent.com/ggml-org/whisper.cpp/"
          "b0a11594aec50892a02cd8d129eee2dfe93a8bb8/samples/jfk.wav")
DIGEST = "59dfb9a4acb36fe2a2affc14bacbee2920ff435cb13cc314a08c13f66ba7860e"


def main():
    with tempfile.TemporaryDirectory() as tmp:
        wav = Path(tmp) / "speech.wav"
        subprocess.run(["curl", "-fsSL", "--max-time", "60", "--retry", "2",
                        "-o", str(wav), SAMPLE], check=True)
        if hashlib.sha256(wav.read_bytes()).hexdigest() != DIGEST:
            raise SystemExit("Unexpected speech fixture digest")
        env = dict(os.environ, SUFLYOR_GIGAAM_V4_TEST_MODELS=tmp,
                   SUFLYOR_GIGAAM_V4_TEST_WAV=str(wav),
                   SUFLYOR_GIGAAM_V4_TEST_DOWNLOAD="1")
        for model in ("gigaam_v4", "gigaam_rnnt"):
            result = subprocess.run(
                ["cargo", "test", "--manifest-path", "overlay-backend/Cargo.toml",
                 "--lib", f"stt::{model}::tests::real_{model}_recognizes_speech",
                 "--", "--ignored", "--exact"],
                env=env, stdout=subprocess.PIPE, text=True, timeout=900,
            )
            print(result.stdout)
            result.check_returncode()
            if "1 passed" not in result.stdout:
                raise SystemExit(f"The live {model} test was not run")
        if "--windows-ui" in sys.argv:
            from gigaam_windows_ui import verify
            verify(Path(tmp))


if __name__ == "__main__":
    main()
