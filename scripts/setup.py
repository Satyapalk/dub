#!/usr/bin/env python3
"""First-run dependency setup for ai-dub — everything installs into a custom folder.

    python setup.py --args args.json --out out.json

args.json:
  { "install_dir": "D:/ai-dub-runtime",
    "components": ["venv", "python", "node", "model_voxcpm", "model_whisper", "model_campplus"],
    "cuda": true, "torch_index": "https://download.pytorch.org/whl/cu126",
    "node": "node", "npm": "npm" }

Layout created under install_dir:
  venv/                                  Python virtual environment (faster-whisper, funasr, edge-tts, voxcpm, torch)
  node/node_modules/openhongguo          Hongguo SDK helper
  models/voxcpm/pretrained_models/VoxCPM2
  models/huggingface/                    faster-whisper weights (HF cache)
  models/modelscope/                     cam++ weights (ModelScope cache)
  install.json                           manifest of what was installed

Every component reports its own ok/message in the output JSON; the script writes
{ "ok": true, "success": <all requested ok>, "components": {...} }.
"""
import argparse
import json
import os
import subprocess
import sys
import time

VENV = "venv"
PY_DEPS = ["faster-whisper>=1.2", "funasr>=1.4", "edge-tts>=7.0", "voxcpm>=2.0", "numpy", "huggingface_hub", "modelscope"]
VOXCPM_REPO = "openbmb/VoxCPM2"
CAMPP_REPO = "iic/speech_campplus_sv_zh-cn_16k-common"

COMPONENT_LABELS = {
    "venv": "Python virtual environment",
    "python": "Python packages (torch, faster-whisper, funasr, edge-tts, voxcpm)",
    "node": "Node helper (openhongguo)",
    "model_voxcpm": "VoxCPM2 model weights",
    "model_whisper": "Whisper large-v3 weights",
    "model_campplus": "cam++ speaker model",
}

WEIGHTS = {"venv": 4, "python": 34, "node": 6, "model_voxcpm": 26, "model_whisper": 20, "model_campplus": 10}
ALL_COMPONENTS = list(WEIGHTS.keys())


def emit(progress, message=""):
    sys.stdout.write("PROGRESS " + json.dumps({"progress": max(0.0, min(1.0, float(progress))), "message": str(message)}) + "\n")
    sys.stdout.flush()


def write_json(path, value):
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    tmp = f"{path}.tmp-{os.getpid()}"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(value, f, ensure_ascii=False, indent=2)
    os.replace(tmp, path)


def tail(text, n=700):
    text = (text or "").strip()
    return text[-n:]


def run(cmd, env=None, timeout=7200, cwd=None):
    """Run a command, return (ok, combined_output_tail)."""
    try:
        proc = subprocess.run(cmd, env=env, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              timeout=timeout, text=True, encoding="utf-8", errors="replace")
        return proc.returncode == 0, tail(proc.stdout)
    except FileNotFoundError as exc:
        return False, f"command not found: {cmd[0]} ({exc})"
    except subprocess.TimeoutExpired:
        return False, f"timed out after {timeout}s: {' '.join(cmd[:4])}"


def venv_python(venv_dir):
    if os.name == "nt":
        return os.path.join(venv_dir, "Scripts", "python.exe")
    return os.path.join(venv_dir, "bin", "python")


def base_env(models_dir):
    env = os.environ.copy()
    env["HF_HOME"] = os.path.join(models_dir, "huggingface")
    env["MODELSCOPE_CACHE"] = os.path.join(models_dir, "modelscope")
    env["TORCH_HOME"] = os.path.join(models_dir, "torch")
    env["VOXCPM_HOME"] = os.path.join(models_dir, "voxcpm")
    env["PYTHONIOENCODING"] = "utf-8"
    env["PYTHONUTF8"] = "1"
    env.setdefault("HF_HUB_DISABLE_SYMLINKS_WARNING", "1")
    return env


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
        install_dir = os.path.abspath(os.path.expanduser(str(args["install_dir"])))
        components = [str(c) for c in (args.get("components") or ALL_COMPONENTS)]
        cuda = bool(args.get("cuda", True))
        torch_index = str(args.get("torch_index") or "https://download.pytorch.org/whl/cu126")
        node = str(args.get("node") or "node")
        npm = str(args.get("npm") or "npm")
        os.makedirs(install_dir, exist_ok=True)
        venv_dir = os.path.join(install_dir, VENV)
        models_dir = os.path.join(install_dir, "models")
        os.makedirs(models_dir, exist_ok=True)
        vpy = venv_python(venv_dir)
        env = base_env(models_dir)
        total_weight = sum(WEIGHTS.get(c, 1) for c in components) or 1
        done_weight = 0
        results = {}

        def progress(message):
            emit(min(0.99, done_weight / total_weight), message)

        def finish(comp, ok, message, detail=""):
            nonlocal done_weight
            results[comp] = {"ok": bool(ok), "message": message, "detail": tail(detail, 900) if detail else ""}
            done_weight += WEIGHTS.get(comp, 1)
            emit(min(0.99, done_weight / total_weight), f"{comp}: {'ok' if ok else 'failed'} — {message}")

        # 1) venv
        if "venv" in components or "python" in components:
            progress("creating Python virtual environment")
            if os.path.isfile(vpy):
                finish("venv", True, f"already exists at {venv_dir}")
            elif "venv" in components:
                ok, log = run([sys.executable, "-m", "venv", venv_dir], env=env, timeout=1800)
                finish("venv", ok and os.path.isfile(vpy), f"created at {venv_dir}" if ok else "venv creation failed", log)
            if "venv" not in components:
                results["venv"] = {"ok": os.path.isfile(vpy), "message": "existing" if os.path.isfile(vpy) else "missing", "detail": ""}

        # 2) python packages
        if "python" in components:
            if not os.path.isfile(vpy):
                finish("python", False, "venv python missing — run the venv component first")
            else:
                progress("upgrading pip (this can take several minutes on first install)")
                ok, log = run([vpy, "-m", "pip", "install", "--upgrade", "pip", "wheel", "setuptools"], env=env)
                cmd = [vpy, "-m", "pip", "install", "--disable-pip-version-check"] + PY_DEPS
                if cuda:
                    cmd += ["torch", "torchaudio", "--extra-index-url", torch_index]
                    progress("installing torch + faster-whisper + funasr + edge-tts + voxcpm (CUDA)")
                else:
                    progress("installing faster-whisper + funasr + edge-tts + voxcpm (CPU)")
                ok, log = run(cmd, env=env, timeout=7200)
                if ok:
                    # Verify what is importable + whether CUDA is live.
                    check = (
                        "import importlib, json, sys\n"
                        "mods = ['faster_whisper','funasr','edge_tts','voxcpm','torch','numpy','huggingface_hub','modelscope']\n"
                        "res = {}\n"
                        "for m in mods:\n"
                        "    try:\n"
                        "        importlib.import_module(m); res[m] = True\n"
                        "    except Exception as e:\n"
                        "        res[m] = False\n"
                        "cuda = False\n"
                        "try:\n"
                        "    import torch; cuda = bool(torch.cuda.is_available())\n"
                        "except Exception:\n"
                        "    pass\n"
                        "print('AI_DUB_CHECK ' + json.dumps({'mods': res, 'cuda': cuda}))\n"
                    )
                    cok, clog = run([vpy, "-c", check], env=env, timeout=300)
                    info = {"mods": {}, "cuda": False}
                    for line in (clog or "").splitlines():
                        if "AI_DUB_CHECK " in line:
                            try:
                                info = json.loads(line.split("AI_DUB_CHECK ", 1)[1])
                            except Exception:
                                pass
                    missing = [k for k, v in (info.get("mods") or {}).items() if not v]
                    if missing:
                        finish("python", False, f"packages missing after install: {', '.join(missing)}", clog)
                    else:
                        note = "CUDA available" if info.get("cuda") else ("CPU only (CUDA not detected)" if cuda else "CPU install")
                        finish("python", True, f"installed — {note}")

        # 3) node helper
        if "node" in components:
            progress("installing openhongguo (Node helper)")
            node_dir = os.path.join(install_dir, "node")
            os.makedirs(node_dir, exist_ok=True)
            pkg_json = os.path.join(node_dir, "package.json")
            if not os.path.isfile(pkg_json):
                with open(pkg_json, "w", encoding="utf-8") as f:
                    json.dump({"name": "ai-dub-node", "private": True, "dependencies": {"openhongguo": "^0.4.1"}}, f, indent=2)
            ok, log = run([npm, "install", "--prefix", node_dir, "--no-audit", "--no-fund", "--loglevel=error"], env=env, timeout=1800)
            entry = os.path.join(node_dir, "node_modules", "openhongguo", "index.js")
            finish("node", ok and os.path.isfile(entry), f"installed openhongguo in {node_dir}" if ok else "npm install failed", log)

        def run_in_venv(comp, code, message, expect_path=None, timeout=7200):
            if not os.path.isfile(vpy):
                finish(comp, False, "venv python missing — install the Python component first")
                return
            progress(message)
            ok, log = run([vpy, "-c", code], env=env, timeout=timeout)
            if expect_path and not os.path.exists(expect_path):
                ok = False
                log = (log + f"\nexpected path missing: {expect_path}").strip()
            finish(comp, ok, message + (" — done" if ok else " — failed"), log)

        # 4) models
        if "model_voxcpm" in components:
            target = os.path.join(models_dir, "voxcpm", "pretrained_models", "VoxCPM2")
            code = (
                "import os\n"
                f"target = r'''{target}'''\n"
                "os.makedirs(target, exist_ok=True)\n"
                "try:\n"
                f"    from huggingface_hub import snapshot_download\n"
                f"    snapshot_download('{VOXCPM_REPO}', local_dir=target)\n"
                "except Exception as e:\n"
                "    print('HF download failed:', e)\n"
                "    from modelscope import snapshot_download as ms_download\n"
                f"    ms_download('{VOXCPM_REPO}', local_dir=target)\n"
                "print('VOXCPM_READY', os.path.isfile(os.path.join(target, 'config.json')))\n"
            )
            run_in_venv("model_voxcpm", code, "downloading VoxCPM2 weights (~2-4 GB)", expect_path=os.path.join(target, "config.json"))

        if "model_whisper" in components:
            code = (
                "import os\n"
                "from huggingface_hub import snapshot_download\n"
                "for repo in ['Systran/faster-whisper-large-v3', 'Systran/faster-whisper-medium']:\n"
                "    try:\n"
                "        p = snapshot_download(repo, allow_patterns=['config.json','model.bin','tokenizer.json','vocabulary.*','preprocessor_config.json'])\n"
                "        print('WHISPER_READY', repo, p)\n"
                "    except Exception as e:\n"
                "        print('skip', repo, e)\n"
            )
            run_in_venv("model_whisper", code, "downloading faster-whisper large-v3 + medium (~4.5 GB)")

        if "model_campplus" in components:
            code = (
                "from modelscope import snapshot_download\n"
                f"p = snapshot_download('{CAMPP_REPO}')\n"
                "print('CAMPP_READY', p)\n"
            )
            run_in_venv("model_campplus", code, "downloading cam++ speaker model (~30 MB)")

        ok_all = all(v.get("ok") for v in results.values()) if results else False
        manifest_path = os.path.join(install_dir, "install.json")
        manifest = {
            "installed_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "install_dir": install_dir,
            "components": results,
            "success": ok_all,
        }
        write_json(manifest_path, manifest)
        note = ""
        if "python" in components and results.get("python", {}).get("ok"):
            note = " | doctor:" + json.dumps(results["python"].get("message", ""), ensure_ascii=False)
        write_json(out, {
            "ok": True,
            "success": ok_all,
            "install_dir": install_dir,
            "manifest": manifest_path,
            "components": results,
            "error": None if ok_all else {"code": "SETUP_INCOMPLETE", "message": "one or more components failed — see components"},
        })
        emit(1.0, "setup finished" if ok_all else "setup finished with failures")
    except Exception as exc:  # noqa: BLE001
        write_json(out, {"ok": False, "error": {"code": "SETUP_ERROR", "message": str(exc)[:800]}})


if __name__ == "__main__":
    main()
