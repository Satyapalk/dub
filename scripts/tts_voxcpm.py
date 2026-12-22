#!/usr/bin/env python3
"""VoxCPM2 zero-shot voice-clone TTS helper for ai-dub.

    python tts_voxcpm.py --args args.json --out out.json

args.json:
  { "out_dir": ".../tts/ep001.en.lines",
    "voxcpm_dir": "D:/voxcpm", "model_path": "" (optional explicit dir),
    "device": "cuda", "cfg_value": 2.0, "inference_timesteps": 10, "normalize": false,
    "lines": [ { "id": 1, "text": "...", "ref_wav": "voices/spk1_ref.wav", "ref_text": "..." }, ... ] }

Each line is cloned from its speaker reference clip (prompt_wav_path + prompt_text, or
reference_wav_path when no transcript exists).  Output: line_0001.wav ... + out.json.
If CUDA runs out of memory the script retries the load / the failing line on CPU.
"""
import argparse
import gc
import json
import os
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


def write_wav(path, samples, sr):
    import numpy as np
    data = np.clip(np.asarray(samples, dtype=np.float32), -1.0, 1.0)
    pcm = (data * 32767.0).astype("<i2").tobytes()
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    with wave.open(path, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(int(sr))
        w.writeframes(pcm)


def resolve_model_path(args):
    explicit = (args.get("model_path") or "").strip()
    if explicit:
        if os.path.isfile(os.path.join(explicit, "config.json")):
            return explicit
        raise FileNotFoundError(f"model_path has no config.json: {explicit}")
    base = (args.get("voxcpm_dir") or os.environ.get("VOXCPM_HOME") or "D:/voxcpm").strip()
    candidates = []
    pm = os.path.join(base, "pretrained_models")
    if os.path.isdir(pm):
        for name in sorted(os.listdir(pm)):
            candidates.append(os.path.join(pm, name))
    candidates.append(os.path.join(base, "VoxCPM2"))
    for cand in candidates:
        cfg = os.path.join(cand, "config.json")
        if os.path.isfile(cfg):
            try:
                with open(cfg, "r", encoding="utf-8") as f:
                    arch = str(json.load(f).get("architecture", "")).lower()
                if arch == "voxcpm2":
                    return cand
            except Exception:
                continue
    raise FileNotFoundError(f"VoxCPM2 model directory not found under {base!r} (looked in pretrained_models)")


def free_memory():
    gc.collect()
    try:
        import torch  # type: ignore
        if torch.cuda.is_available():
            torch.cuda.empty_cache()
    except Exception:
        pass


def load_model(model_path, device):
    from voxcpm import VoxCPM  # type: ignore
    return VoxCPM(voxcpm_model_path=model_path, enable_denoiser=False, optimize=False, device=device)


def synth_one(model, line, cfg_value, timesteps, normalize):
    text = str(line.get("text") or "").strip()
    kwargs = {"text": text, "cfg_value": float(cfg_value), "inference_timesteps": int(timesteps),
              "normalize": bool(normalize), "denoise": False, "retry_badcase": True}
    ref_wav = line.get("ref_wav") or ""
    ref_text = (line.get("ref_text") or "").strip()
    if ref_wav and os.path.isfile(ref_wav):
        if ref_text:
            kwargs["prompt_wav_path"] = ref_wav
            kwargs["prompt_text"] = ref_text
        else:
            kwargs["reference_wav_path"] = ref_wav
    return model.generate(**kwargs)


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
        lines = args.get("lines") or []
        out_dir = args["out_dir"]
        os.makedirs(out_dir, exist_ok=True)
        if not lines:
            write_json(out, {"ok": True, "sample_rate": 0, "lines": []})
            return
        model_path = resolve_model_path(args)
        want_device = str(args.get("device") or "cuda")
        cfg_value = float(args.get("cfg_value") or 2.0)
        timesteps = int(args.get("inference_timesteps") or 10)
        normalize = bool(args.get("normalize", False))
        devices = [want_device] if want_device == "cpu" else [want_device, "cpu"]

        emit(0.03, "loading VoxCPM2")
        t0 = time.time()
        model = None
        device_used = want_device
        errors = []
        for dev in devices:
            try:
                model = load_model(model_path, dev)
                device_used = dev
                break
            except Exception as exc:  # noqa: BLE001
                errors.append(f"load {dev}: {str(exc)[:300]}")
                free_memory()
        if model is None:
            write_json(out, {"ok": False, "error": {"code": "VOXCPM_LOAD_FAILED", "message": " | ".join(errors)[-1200:]}})
            return
        sample_rate = int(getattr(getattr(model, "tts_model", None), "sample_rate", 0) or 16000)
        emit(0.08, f"model ready on {device_used} ({sample_rate} Hz)")

        results = []
        n = len(lines)
        for i, line in enumerate(lines):
            lid = line.get("id")
            wav_name = f"line_{int(lid):04d}.wav" if isinstance(lid, (int, float)) else f"line_{i:04d}.wav"
            wav_path = os.path.join(out_dir, wav_name)
            entry = {"id": lid, "wav": wav_path, "duration_ms": 0, "device": device_used, "error": None}
            text = str(line.get("text") or "").strip()
            if not text:
                entry["error"] = "empty text"
                results.append(entry)
                continue
            attempts = [device_used]
            if device_used != "cpu":
                attempts.append("cpu")
            for attempt_dev in attempts:
                try:
                    if attempt_dev != device_used or model is None:
                        emit(0.08 + 0.9 * i / n, f"reloading on {attempt_dev}")
                        try:
                            del model
                        except Exception:
                            pass
                        free_memory()
                        model = load_model(model_path, attempt_dev)
                        device_used = attempt_dev
                        sample_rate = int(getattr(getattr(model, "tts_model", None), "sample_rate", 0) or 16000)
                    audio = synth_one(model, line, cfg_value, timesteps, normalize)
                    write_wav(wav_path, audio, sample_rate)
                    entry["duration_ms"] = int(round(len(audio) * 1000.0 / sample_rate))
                    entry["device"] = attempt_dev
                    entry["error"] = None
                    break
                except Exception as exc:  # noqa: BLE001
                    entry["error"] = str(exc)[:300]
                    free_memory()
            emit(0.08 + 0.9 * (i + 1) / n, f"line {i + 1}/{n}")
            results.append(entry)

        ok_lines = sum(1 for r in results if not r.get("error"))
        write_json(out, {
            "ok": ok_lines > 0,
            "sample_rate": sample_rate,
            "device_used": device_used,
            "fallback_used": device_used != want_device,
            "model_path": model_path,
            "elapsed_ms": int((time.time() - t0) * 1000),
            "lines": results,
            "error": None if ok_lines > 0 else {"code": "VOXCPM_FAILED", "message": " | ".join(errors)[-800:] or "all lines failed"},
        })
        emit(1.0, f"done: {ok_lines}/{len(results)} lines on {device_used}")
    except Exception as exc:  # noqa: BLE001
        write_json(out, {"ok": False, "error": {"code": "VOXCPM_ERROR", "message": str(exc)[:800]}})


if __name__ == "__main__":
    main()
