#!/usr/bin/env python3
"""
Fetch YouTube auto-CC transcripts for the corpus.

Three modes:

  # 1. Online via youtube-transcript-api (fails if YouTube blocks your IP)
  python fetch-transcripts.py <video_id_or_url> [<video_id_or_url> ...]

  # 2. Import local .vtt, .srt, timestamped .txt or transcript .json
  python fetch-transcripts.py --from-file <path> --video-id <id>

  # 3. Import a directory of these files (file stem = video ID)
  python fetch-transcripts.py --from-dir <dir>

Output: cases/raw/<video_id>/transcript.txt + transcript.json
"""

import argparse
import json
import re
import sys
import tempfile
from pathlib import Path
from urllib.parse import parse_qs, urlsplit


VIDEO_ID_RE = re.compile(r"[A-Za-z0-9_-]{11}")
TIMESTAMP = r"(?:(\d{2,}):)?(\d{2}):(\d{2})[.,](\d{3})"
VTT_TS_RE = re.compile(rf"^[ \t]*{TIMESTAMP}[ \t]*-->[ \t]*{TIMESTAMP}", re.MULTILINE)


def extract_id(s: str) -> str:
    """Extract a single YouTube ID before contacting the transcript API."""
    s = s.strip()
    if VIDEO_ID_RE.fullmatch(s):
        return s
    url = urlsplit(s if "://" in s else "https://" + s)
    path = url.path.strip("/")
    video_id = ""
    if url.hostname in ("youtu.be", "www.youtu.be"):
        video_id = path
    elif url.hostname in ("youtube.com", "www.youtube.com", "m.youtube.com", "music.youtube.com"):
        if path == "watch":
            video_id = parse_qs(url.query).get("v", [""])[0]
        elif path.startswith(("shorts/", "embed/", "live/")):
            video_id = path.split("/", 1)[1]
    if url.scheme not in ("http", "https") or not VIDEO_ID_RE.fullmatch(video_id):
        raise ValueError("expected an 11-character video ID or a supported YouTube video URL")
    return video_id


def fmt_timestamp(t: float) -> str:
    h = int(t // 3600)
    m = int((t % 3600) // 60)
    s = int(t % 60)
    return f"{h:02d}:{m:02d}:{s:02d}"


def parse_ts(h, m, s, ms) -> float:
    return int(h or 0) * 3600 + int(m) * 60 + int(s) + int(ms) / 1000.0


def parse_vtt_or_srt(text: str) -> list[dict]:
    """Returns list of {start, duration, text}. Works for both VTT and SRT."""
    snippets = []
    lines = text.split("\n")
    i = 0
    while i < len(lines):
        line = lines[i].strip()
        m = VTT_TS_RE.match(line)
        if not m:
            i += 1
            continue
        start = parse_ts(m.group(1), m.group(2), m.group(3), m.group(4))
        end = parse_ts(m.group(5), m.group(6), m.group(7), m.group(8))
        # Collect cue text until blank line or next timestamp
        text_lines = []
        i += 1
        while i < len(lines) and lines[i].strip() and not VTT_TS_RE.match(lines[i].strip()):
            # Cue numbers and NOTE/STYLE blocks occur outside the cue text.
            t = re.sub(r"<[^>]+>", "", lines[i]).strip()
            if t:
                text_lines.append(t)
            i += 1
        if text_lines:
            snippets.append({
                "start": start,
                "duration": end - start,
                "text": " ".join(text_lines),
            })
    return snippets


def parse_plain_youtube_transcript(text: str) -> list[dict]:
    """YouTube's UI transcript copy gives lines like:

      0:00
      Hello and welcome to today's interview

      0:05
      We'll be covering Kubernetes basics

    Some variants have timestamp inline ("[0:00] Hello..."). Be tolerant.
    """
    snippets = []
    lines = [l.rstrip() for l in text.split("\n")]
    ts_re = re.compile(r"^\[?(\d+):(\d{2})(?::(\d{2}))?\]?$")
    inline_re = re.compile(r"^\[?(\d+):(\d{2})(?::(\d{2}))?\]?\s+(.+)$")
    i = 0
    while i < len(lines):
        line = lines[i].strip()
        if not line:
            i += 1
            continue
        # Inline timestamp + text on same line
        m = inline_re.match(line)
        if m:
            h, mn, s = m.group(1), m.group(2), m.group(3)
            if s is None:
                # m:ss → 0:mm:ss
                start = int(h) * 60 + int(mn)
            else:
                start = int(h) * 3600 + int(mn) * 60 + int(s)
            snippets.append({"start": float(start), "duration": 0.0, "text": m.group(4).strip()})
            i += 1
            continue
        # Standalone timestamp; next non-empty line is text
        m = ts_re.match(line)
        if m:
            h, mn, s = m.group(1), m.group(2), m.group(3)
            if s is None:
                start = int(h) * 60 + int(mn)
            else:
                start = int(h) * 3600 + int(mn) * 60 + int(s)
            i += 1
            text_lines = []
            while i < len(lines) and lines[i].strip() and not ts_re.match(lines[i].strip()) and not inline_re.match(lines[i].strip()):
                text_lines.append(lines[i].strip())
                i += 1
            if text_lines:
                snippets.append({
                    "start": float(start),
                    "duration": 0.0,
                    "text": " ".join(text_lines),
                })
            continue
        i += 1
    # Backfill durations as gap to next snippet
    for j in range(len(snippets) - 1):
        snippets[j]["duration"] = max(0.5, snippets[j + 1]["start"] - snippets[j]["start"])
    if snippets:
        snippets[-1]["duration"] = 3.0  # rough guess for last
    return snippets


def parse_file(path: Path) -> list[dict]:
    """Auto-detect format by extension + content sniff."""
    text = path.read_text(encoding="utf-8-sig")
    suffix = path.suffix.lower()
    if suffix in (".vtt", ".srt"):
        return parse_vtt_or_srt(text)
    if suffix == ".json":
        data = json.loads(text)
        if not isinstance(data, list) or not all(
            isinstance(item, dict) and {"start", "duration", "text"} <= item.keys()
            for item in data
        ):
            raise ValueError("expected a JSON array of transcript snippets")
        return data
    # Fallback: plain text from YouTube UI
    if VTT_TS_RE.search(text):
        return parse_vtt_or_srt(text)
    return parse_plain_youtube_transcript(text)


def fetch_online(video_id: str) -> list[dict]:
    """Use youtube-transcript-api if installed + IP not blocked."""
    try:
        from youtube_transcript_api import YouTubeTranscriptApi  # type: ignore
    except ImportError:
        raise RuntimeError(
            "pip install --user youtube-transcript-api  (or use --from-file)"
        )
    api = YouTubeTranscriptApi()
    transcript_list = api.list(video_id)
    # Prefer Russian (manual > auto), then English, then anything.
    candidates = []
    for t in transcript_list:
        rank = (
            0 if t.language_code == "ru" and not t.is_generated
            else 1 if t.language_code == "ru"
            else 2 if t.language_code.startswith("en") and not t.is_generated
            else 3 if t.language_code.startswith("en")
            else 4
        )
        candidates.append((rank, t))
    candidates.sort(key=lambda x: x[0])
    if not candidates:
        raise RuntimeError("no transcripts available")
    fetched = candidates[0][1].fetch()
    return [{"start": s.start, "duration": s.duration, "text": s.text} for s in fetched]


def save(video_id: str, snippets: list[dict], out_root: Path) -> dict:
    if (not video_id or video_id.endswith((".", " ")) or video_id.casefold() == "manifest.json"
            or re.search(r'[\\/:*?"<>|\x00-\x1f]', video_id)):
        raise ValueError("video ID must be a single directory name")
    if not snippets or not any(s["text"].strip() for s in snippets):
        raise ValueError("no timestamped transcript text found")

    duration = int(snippets[-1]["start"] + snippets[-1]["duration"])
    lines = [f"[{fmt_timestamp(s['start'])}] {s['text'].replace(chr(10), ' ').strip()}" for s in snippets]
    files = {
        "transcript.txt": "\n".join(lines),
        "transcript.json": json.dumps(snippets, ensure_ascii=False, indent=2),
    }
    case_dir = out_root / video_id
    if case_dir.is_symlink():
        raise ValueError("case directory must not be a symbolic link")
    if case_dir.exists():
        # A retry of an identical import is safe. Never replace a different case.
        for name, content in files.items():
            path = case_dir / name
            if path.is_symlink() or not path.is_file() or path.read_text(encoding="utf-8") != content:
                raise FileExistsError(f"case {video_id} already exists; choose another ID")
    else:
        out_root.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=out_root) as staging:
            for name, content in files.items():
                (Path(staging) / name).write_text(content, encoding="utf-8")
            Path(staging).rename(case_dir)

    return {"video_id": video_id, "snippets": len(snippets), "duration_sec": duration}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("urls", nargs="*", help="YouTube URLs or 11-char IDs (online mode)")
    parser.add_argument("--from-file", help="Local subtitle or transcript file")
    parser.add_argument("--video-id", help="Required with --from-file: a single directory name")
    parser.add_argument("--from-dir", help="Import .vtt/.srt/.txt/.json files with unique stems, except manifest.json")
    args = parser.parse_args()

    out_root = Path(__file__).resolve().parents[1] / "cases" / "raw"
    manifest = out_root / "manifest.json"
    if args.from_file:
        if not args.video_id:
            parser.error("--from-file requires --video-id")
        sources = [(args.video_id, Path(args.from_file))]
    elif args.from_dir:
        directory = Path(args.from_dir)
        if not directory.is_dir():
            parser.error("--from-dir requires an existing directory")
        sources = []
        seen = {}
        for path in sorted(directory.iterdir()):
            if not path.is_file() or path.name.casefold() == "manifest.json":
                continue
            if path.suffix.lower() not in (".vtt", ".srt", ".txt", ".json"):
                continue
            # Detect conflicts before writing either file, including on Windows.
            key = path.stem.casefold()
            if key in seen:
                parser.error(f"{seen[key]} and {path.name} share an ID; use --from-file with distinct IDs")
            seen[key] = path.name
            sources.append((path.stem, path))
    else:
        if not args.urls:
            parser.print_help()
            sys.exit(2)
        try:
            sources = [(extract_id(url), None) for url in args.urls]
        except ValueError as exc:
            parser.error(str(exc))

    index = {}
    if manifest.exists():
        try:
            previous = json.loads(manifest.read_text(encoding="utf-8"))
            if not isinstance(previous, list):
                raise ValueError("expected a list")
            index = {entry["video_id"]: entry for entry in previous}
        except (OSError, ValueError, KeyError, TypeError):
            parser.error("cannot read the existing manifest.json; leaving it unchanged")

    ok = 0
    for vid, path in sources:
        label = f"file: {path.name}" if path else "online"
        print(f"== {vid} ({label}) ==", flush=True)
        try:
            snippets = parse_file(path) if path else fetch_online(vid)
            info = save(vid, snippets, out_root)
        except Exception as exc:
            print(f"  FAILED: {type(exc).__name__}: {str(exc)[:160]}", file=sys.stderr)
            continue
        print(f"  saved {info['snippets']} snippets ({info['duration_sec']}s)", flush=True)
        index[vid] = info
        ok += 1

    if ok:
        with tempfile.TemporaryDirectory(dir=out_root) as staging:
            updated = Path(staging) / manifest.name
            updated.write_text(json.dumps(list(index.values()), ensure_ascii=False, indent=2), encoding="utf-8")
            updated.replace(manifest)
    print(f"\nDone: {ok}/{len(sources)} transcripts saved to {out_root}", flush=True)
    sys.exit(0 if ok == len(sources) else 1)


if __name__ == "__main__":
    main()
