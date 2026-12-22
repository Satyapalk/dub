#!/usr/bin/env python3
"""edge-tts helper for ai-dub (one fixed voice per speaker; used for languages VoxCPM2
does not cover — e.g. Khmer — and as the automatic fallback when VoxCPM2 is unavailable).

    python tts_edge.py --args args.json --out out.json

args.json:
  { "out_dir": ".../tts/ep001.km.lines", "ffmpeg": "ffmpeg",
    "lines": [ { "id": 1, "text": "...", "voice": "km-KH-SreymomNeural", "rate": "+0%" }, ... ] }

Outputs line_0001.mp3 + line_0001.wav (when ffmpeg is available) and out.json.
"""
import argparse
import asyncio
import json
import os
import subprocess
import sys
import time
import wave


def emit(progress, message=""):
    sys.stdout.write("PROGRESS " + json.dumps({"progress": max(0.0, min(1.0, float(progress))), "message": str(message)}) + "\n")
    sys.stdout.flush()


def write_json(path, value):
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    tmp = f"{path}.tmp-{os.getpid()}"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(value, f, ensure_ascii=False, indent=2)
    os.replace(tmp, path)


def wav_duration_ms(path):
    try:
        with wave.open(path, "rb") as w:
            return int(round(w.getnframes() * 1000.0 / max(1, w.getframerate())))
    except Exception:
        return 0


async def run(args, out):
    try:
        import edge_tts  # type: ignore
    except Exception as exc:  # noqa: BLE001
        write_json(out, {"ok": False, "error": {"code": "EDGE_TTS_MISSING", "message": str(exc)[:400]}})
        return
    lines = args.get("lines") or []
    out_dir = args["out_dir"]
    os.makedirs(out_dir, exist_ok=True)
    ffmpeg = str(args.get("ffmpeg") or "ffmpeg")
    results = []
    t0 = time.time()
    n = len(lines)
    emit(0.03, "edge-tts ready")
    for i, line in enumerate(lines):
        lid = line.get("id")
        stem = f"line_{int(lid):04d}" if isinstance(lid, (int, float)) else f"line_{i:04d}"
        mp3 = os.path.join(out_dir, stem + ".mp3")
        wav = os.path.join(out_dir, stem + ".wav")
        entry = {"id": lid, "wav": None, "mp3": None, "duration_ms": 0, "voice": line.get("voice"), "error": None}
        text = str(line.get("text") or "").strip()
        voice = str(line.get("voice") or "").strip()
        if not text or not voice:
            entry["error"] = "empty text or voice"
            results.append(entry)
            continue
        try:
            last_exc = None
            for attempt in range(3):
                try:
                    comm = edge_tts.Communicate(text, voice, rate=str(line.get("rate") or "+0%"))
                    await comm.save(mp3)
                    last_exc = None
                    break
                except Exception as exc:  # noqa: BLE001
                    last_exc = exc
                    await asyncio.sleep(1.5 * (attempt + 1))
            if last_exc is not None:
                raise last_exc
            if os.path.isfile(mp3) and os.path.getsize(mp3) > 0:
                entry["mp3"] = mp3
                try:
                    subprocess.run([ffmpeg, "-y", "-v", "error", "-i", mp3, "-ac", "1", "-ar", "48000",
                                    "-c:a", "pcm_s16le", wav], check=True, capture_output=True, timeout=120)
                    if os.path.isfile(wav) and os.path.getsize(wav) > 44:
                        entry["wav"] = wav
                        entry["duration_ms"] = wav_duration_ms(wav)
                except Exception as exc:  # noqa: BLE001
                    entry["error"] = f"ffmpeg convert failed: {str(exc)[:160]}"
            else:
                entry["error"] = "edge-tts produced no audio"
        except Exception as exc:  # noqa: BLE001
            entry["error"] = str(exc)[:300]
        emit(0.03 + 0.94 * (i + 1) / max(1, n), f"line {i + 1}/{n}")
        results.append(entry)
    ok_lines = sum(1 for r in results if r.get("error") is None and (r.get("wav") or r.get("mp3")))
    write_json(out, {
        "ok": ok_lines > 0,
        "engine": "edge",
        "elapsed_ms": int((time.time() - t0) * 1000),
        "lines": results,
        "error": None if ok_lines > 0 else {"code": "EDGE_FAILED", "message": "all edge-tts lines failed"},
    })
    emit(1.0, f"done: {ok_lines}/{len(results)} lines")
    if n and ok_lines == 0:
        # surface the first real error for the caller's log
        first = next((r.get("error") for r in results if r.get("error")), None)
        if first:
            data = json.load(open(out, "r", encoding="utf-8"))
            data["error"]["message"] = f"{first} | {data['error']['message']}"
            write_json(out, data)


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
        asyncio.run(run(args, out))
    except Exception as exc:  # noqa: BLE001
        write_json(out, {"ok": False, "error": {"code": "EDGE_ERROR", "message": str(exc)[:600]}})


if __name__ == "__main__":
    main()
