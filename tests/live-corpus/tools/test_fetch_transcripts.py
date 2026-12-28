"""Offline checks. The CLI always runs from a temporary copy of the script."""

import importlib.util
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock


SCRIPT = Path(__file__).with_name("fetch-transcripts.py")
SPEC = importlib.util.spec_from_file_location("fetch_transcripts", SCRIPT)
fetch = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(fetch)

SRT = "1\n00:00:01,250 --> 00:00:03,750\nsample\n"
VTT = "WEBVTT\n\n00:01.250 --> 00:03.750 align:start\nsample\n"
SNIPPETS = [{"start": 1.25, "duration": 2.5, "text": "sample"}]


class ParserTests(unittest.TestCase):
    def test_cue_times_with_and_without_hours(self):
        for text in (SRT, VTT, VTT.replace("00:03.", "00:00:03.")):
            with self.subTest(text=text):
                self.assertEqual(fetch.parse_vtt_or_srt(text), SNIPPETS)

    def test_cue_text_is_not_metadata(self):
        text = "NOTE Header\n\nSTYLE\n::cue { color: blue }\n\n" + SRT.replace(
            "sample", "2026\nNOTE in speech\nSTYLE in speech\n<c>sample</c>"
        )
        self.assertEqual(fetch.parse_vtt_or_srt(text)[0]["text"], "2026 NOTE in speech STYLE in speech sample")

    def test_adjacent_cues(self):
        cues = SRT + "00:00:04,000 --> 00:00:05,000\nnext"
        self.assertEqual([s["text"] for s in fetch.parse_vtt_or_srt(cues)], ["sample", "next"])

    def test_video_id_and_supported_urls(self):
        video = "vX0aB5_f-28"
        for pattern in ("{}", "https://youtu.be/{}?t=2", "https://www.youtube.com/watch?t=2&v={}",
                        "https://m.youtube.com/shorts/{}", "https://youtube.com/embed/{}"):
            with self.subTest(pattern=pattern):
                self.assertEqual(fetch.extract_id(pattern.format(video)), video)
        for source in ("short", "https://other.invalid/watch?v=" + video,
                       "https://youtube.com/channel/" + video, "https://youtu.be/" + video + "0"):
            with self.subTest(source=source), self.assertRaises(ValueError):
                fetch.extract_id(source)


class ImportTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.source = self.root / "incoming"
        self.source.mkdir()
        self.script = self.root / "tools" / SCRIPT.name
        self.script.parent.mkdir()
        shutil.copyfile(SCRIPT, self.script)
        self.output = self.root / "cases" / "raw"
        self.manifest = self.output / "manifest.json"

    def run_cli(self, *arguments, success=True):
        result = subprocess.run([sys.executable, "-B", self.script, *arguments], cwd=self.root,
                                capture_output=True, text=True, encoding="utf-8")
        self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        return result

    def test_text_detection_and_genuine_json(self):
        files = {"first.txt": SRT, "second.txt": VTT, "third.json": json.dumps(SNIPPETS)}
        for name, data in files.items():
            (self.source / name).write_text(data, encoding="utf-8-sig")
        self.run_cli("--from-dir", self.source)
        for name in files:
            path = self.output / Path(name).stem / "transcript.json"
            self.assertEqual(json.loads(path.read_text(encoding="utf-8")), SNIPPETS)
        self.assertEqual(len(json.loads(self.manifest.read_text(encoding="utf-8"))), 3)

    def test_repeated_directory_import_skips_own_index(self):
        self.output.mkdir(parents=True)
        (self.output / "talk.srt").write_text(SRT, encoding="utf-8")
        self.run_cli("--from-dir", self.output)
        original = self.manifest.read_bytes()
        self.run_cli("--from-dir", self.output)
        self.assertFalse((self.output / "manifest").exists())
        self.assertEqual(self.manifest.read_bytes(), original)

    def test_no_fake_records_for_empty_input_or_non_transcript_json(self):
        for name, data in (("a.txt", "No timestamps"), ("b.json", '[{"video_id":"b"}]'),
                           ("c.vtt", "WEBVTT\n"), ("d.json", "[]")):
            (self.source / name).write_text(data, encoding="utf-8")
        self.run_cli("--from-dir", self.source, success=False)
        self.assertFalse(list(self.output.glob("*/transcript.*")))

    def test_colliding_sources_are_rejected_before_writing(self):
        (self.source / "talk.srt").write_text(SRT, encoding="utf-8")
        (self.source / "talk.vtt").write_text(VTT.replace("sample", "other"), encoding="utf-8")
        result = self.run_cli("--from-dir", self.source, success=False)
        self.assertIn("talk.srt", result.stderr)
        self.assertIn("talk.vtt", result.stderr)
        self.assertFalse((self.output / "talk").exists())

    def test_existing_case_and_manifest_survive_conflicting_single_import(self):
        source = self.source / "talk.srt"
        source.write_text(SRT, encoding="utf-8")
        args = ("--from-file", source, "--video-id", "test-1")
        self.run_cli(*args)
        case = self.output / "test-1"
        originals = {p: p.read_bytes() for p in (self.manifest, case / "transcript.txt", case / "transcript.json")}
        source.write_text(SRT.replace("sample", "different"), encoding="utf-8")
        self.run_cli(*args, success=False)
        for path, expected in originals.items():
            self.assertEqual(path.read_bytes(), expected)

    def test_manual_id_is_one_directory_name(self):
        source = self.source / "talk.srt"
        source.write_text(SRT, encoding="utf-8")
        for name in (".", "..", "../outside", "sub/dir", r"sub\dir", "C:drive", str(self.root / "absolute")):
            with self.subTest(name=name):
                self.run_cli("--from-file", source, "--video-id", name, success=False)
        self.assertFalse(list(self.root.rglob("transcript.*")))

    def test_failed_second_write_leaves_no_partial_case(self):
        write_text = Path.write_text

        def fail_json(path, *args, **kwargs):
            if path.suffix == ".json":
                raise OSError("synthetic write failure")
            return write_text(path, *args, **kwargs)

        with mock.patch.object(Path, "write_text", fail_json), self.assertRaises(OSError):
            fetch.save("talk", SNIPPETS, self.output)
        self.assertFalse(list(self.output.iterdir()))
        self.assertEqual(fetch.save("talk", SNIPPETS, self.output)["snippets"], 1)

    def test_manifest_preserves_previous_cases_and_skips_failures(self):
        source = self.source / "first.srt"
        source.write_text(SRT, encoding="utf-8")
        self.run_cli("--from-file", source, "--video-id", "prior")
        (self.source / "missing.txt").write_text("no timestamps", encoding="utf-8")
        self.run_cli("--from-dir", self.source, success=False)
        index = json.loads(self.manifest.read_text(encoding="utf-8"))
        self.assertEqual([row["video_id"] for row in index], ["prior", "first"])

    def test_unreadable_manifest_is_not_replaced(self):
        self.output.mkdir(parents=True)
        self.manifest.write_text("incomplete", encoding="utf-8")
        (self.source / "first.srt").write_text(SRT, encoding="utf-8")
        self.run_cli("--from-dir", self.source, success=False)
        self.assertEqual(self.manifest.read_text(encoding="utf-8"), "incomplete")
        self.assertFalse((self.output / "first").exists())
