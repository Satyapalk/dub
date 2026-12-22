#!/usr/bin/env python3
"""Small SRT utility for ai-dub.

    python srt_tool.py --args args.json --out out.json

args.json "cmd":
  info      { "srt": "x.srt" }                               -> cue count, total span, overlaps
  shift     { "srt": "x.srt", "offset_ms": 250, "dst": "y.srt" }
  normalize { "srt": "x.srt", "dst": "y.srt", "min_cue_ms": 500, "gap_ms": 40 }
            sorts cues, drops empty text, clamps overlapping cues so they never cross the
            next cue (when the overlap is larger than gap_ms) and bumps zero/negative cues.
  from_segments { "segments": [{start_ms,end_ms,text}], "dst": "y.srt" }

The production SRT audit lives in Rust (crates/subs); this tool is for manual clean-ups and
for the few places where a cleaned copy is written straight from Python.
"""
import argparse
import json
import os
import re
import sys

TS_RE = re.compile(r"(\d+):(\d{1,2}):(\d{1,2})[,.](\d{1,3})")


def emit(progress, message=""):
    sys.stdout.write("PROGRESS " + json.dumps({"progress": float(progress), "message": str(message)}) + "\n")
    sys.stdout.flush()


def write_json(path, value):
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    tmp = f"{path}.tmp-{os.getpid()}"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(value, f, ensure_ascii=False, indent=2)
    os.replace(tmp, path)


def parse_ts(text):
    m = TS_RE.search(text)
    if not m:
        return None
    h, mi, s, ms = m.groups()
    ms = (ms + "00")[:3]
    return int(h) * 3600000 + int(mi) * 60000 + int(s) * 1000 + int(ms)


def fmt_ts(ms):
    ms = max(0, int(ms))
    h, rem = divmod(ms, 3600000)
    m, rem = divmod(rem, 60000)
    s, milli = divmod(rem, 1000)
    return f"{h:02d}:{m:02d}:{s:02d},{milli:03d}"


def parse_srt(text):
    text = text.replace("\r\n", "\n").replace("\r", "\n").lstrip("\ufeff")
    cues = []
    for block in re.split(r"\n\s*\n", text):
        lines = [l for l in block.split("\n") if l.strip() != ""]
        if not lines:
            continue
        idx = 0
        if lines[0].strip().isdigit():
            idx = 1
        if idx >= len(lines) or "-->" not in lines[idx]:
            continue
        left, right = lines[idx].split("-->", 1)
        start = parse_ts(left)
        end = parse_ts(right)
        if start is None or end is None:
            continue
        body = "\n".join(lines[idx + 1:]).strip()
        cues.append({"start_ms": start, "end_ms": end, "text": body})
    return cues


def format_srt(cues):
    out = []
    for i, c in enumerate(cues, 1):
        out.append(f"{i}\n{fmt_ts(c['start_ms'])} --> {fmt_ts(c['end_ms'])}\n{c['text']}\n")
    return "\n".join(out)


def read_cues(path):
    with open(path, "r", encoding="utf-8-sig") as f:
        return parse_srt(f.read())


def write_text(path, text):
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--args", required=True)
    ap.add_argument("--out", required=True)
    ns = ap.parse_args()
    out = ns.out
    try:
        with open(ns.args, "r", encoding="utf-8") as f:
            args = json.load(f)
        out = args.get("out") or out
        cmd = str(args.get("cmd") or "info")
        if cmd == "info":
            cues = read_cues(args["srt"])
            overlaps = sum(1 for a, b in zip(cues, cues[1:]) if a["end_ms"] > b["start_ms"])
            write_json(out, {
                "ok": True,
                "cues": len(cues),
                "first_start_ms": cues[0]["start_ms"] if cues else 0,
                "last_end_ms": max((c["end_ms"] for c in cues), default=0),
                "overlaps": overlaps,
                "empty_cues": sum(1 for c in cues if not c["text"].strip()),
            })
        elif cmd == "shift":
            offset = int(args.get("offset_ms") or 0)
            cues = read_cues(args["srt"])
            for c in cues:
                c["start_ms"] = max(0, c["start_ms"] + offset)
                c["end_ms"] = max(c["start_ms"] + 1, c["end_ms"] + offset)
            dst = args.get("dst") or args["srt"]
            write_text(dst, format_srt(cues))
            write_json(out, {"ok": True, "dst": dst, "cues": len(cues), "offset_ms": offset})
        elif cmd == "normalize":
            gap = int(args.get("gap_ms") or 40)
            min_cue = int(args.get("min_cue_ms") or 500)
            cues = [c for c in read_cues(args["srt"]) if c["text"].strip()]
            cues.sort(key=lambda c: (c["start_ms"], c["end_ms"]))
            for i, c in enumerate(cues):
                if c["end_ms"] - c["start_ms"] < min_cue:
                    c["end_ms"] = c["start_ms"] + min_cue
            for a, b in zip(cues, cues[1:]):
                if a["end_ms"] > b["start_ms"] - gap and a["end_ms"] > b["start_ms"] + gap:
                    a["end_ms"] = max(a["start_ms"] + 1, b["start_ms"] - gap)
            dst = args.get("dst") or args["srt"]
            write_text(dst, format_srt(cues))
            write_json(out, {"ok": True, "dst": dst, "cues": len(cues)})
        elif cmd == "from_segments":
            segs = args.get("segments") or []
            cues = [{"start_ms": int(s["start_ms"]), "end_ms": int(s["end_ms"]), "text": str(s["text"]).strip()} for s in segs if str(s.get("text", "")).strip()]
            dst = args["dst"]
            write_text(dst, format_srt(cues))
            write_json(out, {"ok": True, "dst": dst, "cues": len(cues)})
        else:
            write_json(out, {"ok": False, "error": {"code": "UNKNOWN_CMD", "message": f"unknown cmd: {cmd}"}})
    except Exception as exc:  # noqa: BLE001
        write_json(out, {"ok": False, "error": {"code": "SRT_TOOL_ERROR", "message": str(exc)[:600]}})


if __name__ == "__main__":
    main()
