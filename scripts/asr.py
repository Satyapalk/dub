#!/usr/bin/env python3
"""ASR helper for ai-dub: faster-whisper -> JSON segments with millisecond timings.

    python asr.py --args args.json --out out.json

args.json:
  { "audio": "ep001.wav", "out": "ep001.asr.json",
    "model": "large-v3", "fallback_model": "medium",
    "device": "cuda", "compute_type": "int8",
    "language": "zh", "beam_size": 5, "vad_filter": true, "initial_prompt": "" }

The script never raises to the caller for expected failures: it writes
{ "ok": false, "error": {...} } and exits 0.  VRAM trouble is handled here:
large-v3 -> fallback model -> CPU int8 (one tier at a time).
"""
import argparse
import gc
import json
import os
import sys
import time


def emit(progress, message=""):
    sys.stdout.write("PROGRESS " + json.dumps({"progress": max(0.0, min(1.0, float(progress))), "message": str(message)}) + "\n")
    sys.stdout.flush()


def write_json(path, value):
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    tmp = f"{path}.tmp-{os.getpid()}"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(value, f, ensure_ascii=False, indent=2)
    os.replace(tmp, path)


def free_memory():
    gc.collect()
    try:
        import torch  # type: ignore
        if torch.cuda.is_available():
            torch.cuda.empty_cache()
    except Exception:
        pass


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
        audio = args["audio"]
        if not os.path.isfile(audio):
            raise FileNotFoundError(f"audio not found: {audio}")
        model_name = str(args.get("model") or "large-v3")
        fallback = str(args.get("fallback_model") or "medium")
        device = str(args.get("device") or "cuda")
        compute = str(args.get("compute_type") or "int8")
        language = args.get("language") or None
        beam = int(args.get("beam_size") or 5)
        vad = bool(args.get("vad_filter", True))
        prompt = args.get("initial_prompt") or None

        plan = [(model_name, device, compute)]
        if fallback and fallback != model_name:
            plan.append((fallback, device, compute))
        if device != "cpu":
            plan.append((fallback or model_name, "cpu", "int8"))
            if fallback and fallback != model_name:
                plan.append((model_name, "cpu", "int8"))

        emit(0.02, "loading faster-whisper")
        from faster_whisper import WhisperModel

        errors = []
        for idx, (m, dev, ct) in enumerate(plan):
            model = None
            try:
                emit(0.04 + min(0.08 * idx, 0.2), f"loading whisper {m} ({dev}/{ct})")
                t0 = time.time()
                model = WhisperModel(m, device=dev, compute_type=ct)
                emit(0.14, f"transcribing with {m} on {dev}")
                segments_iter, info = model.transcribe(
                    audio,
                    language=language,
                    beam_size=beam,
                    vad_filter=vad,
                    initial_prompt=prompt,
                    condition_on_previous_text=True,
                )
                duration = float(getattr(info, "duration", 0.0) or 0.0)
                detected = str(getattr(info, "language", "") or language or "")
                segs = []
                last_emit = 0.0
                for seg in segments_iter:
                    text = (seg.text or "").strip()
                    if not text:
                        continue
                    start_ms = int(round(max(0.0, float(seg.start)) * 1000))
                    end_ms = int(round(max(float(seg.start), float(seg.end)) * 1000))
                    if end_ms <= start_ms:
                        end_ms = start_ms + 200
                    segs.append({"start_ms": start_ms, "end_ms": end_ms, "text": text})
                    now = time.time()
                    if duration > 0 and now - last_emit > 0.4:
                        last_emit = now
                        emit(0.14 + 0.84 * min(1.0, float(seg.end) / duration), f"{len(segs)} lines")
                if duration <= 0 and segs:
                    duration = segs[-1]["end_ms"] / 1000.0
                write_json(out, {
                    "ok": True,
                    "language": detected,
                    "model_used": m,
                    "device_used": dev,
                    "compute_type": ct,
                    "fallback_used": idx > 0,
                    "duration_ms": int(duration * 1000),
                    "elapsed_ms": int((time.time() - t0) * 1000),
                    "segments": segs,
                })
                emit(1.0, f"done: {len(segs)} lines ({m} on {dev})")
                return
            except Exception as exc:  # noqa: BLE001 - every failure moves to the next tier
                errors.append(f"{m}/{dev}/{ct}: {str(exc)[:300]}")
                try:
                    del model
                except Exception:
                    pass
                free_memory()
                emit(0.12, f"retry after failure: {str(exc)[:100]}")
        write_json(out, {"ok": False, "error": {"code": "ASR_FAILED", "message": " | ".join(errors)[-1500:]}})
    except Exception as exc:  # noqa: BLE001
        write_json(out, {"ok": False, "error": {"code": "ASR_ERROR", "message": str(exc)[:600]}})


if __name__ == "__main__":
    main()
