#!/usr/bin/env python3
"""Speaker diarization + voice similarity helper for ai-dub (3D-Speaker cam++, local CPU).

Two commands (selected with args.json "cmd"):

  diarize: cut each ASR line out of the 16 kHz mono wav, embed every line with cam++,
           agglomerative-cluster the embeddings, match clusters against already known
           series voices, pick one reference clip per speaker and write it to
           <voices_dir>/spkN_ref.wav for new speakers.

  compare: cosine similarity for (ref, test) wav pairs — used by the TTS clone audit and
           by anything else that wants to compare two clips with the same cam++ model.

invocation:  python diarize.py --args args.json --out out.json
"""
import argparse
import json
import os
import shutil
import sys
import tempfile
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


def read_wav(path):
    """Return (mono float32 samples in [-1, 1], sample_rate)."""
    import numpy as np
    with wave.open(path, "rb") as w:
        ch = w.getnchannels()
        sw = w.getsampwidth()
        sr = w.getframerate()
        n = w.getnframes()
        raw = w.readframes(n)
    if sw == 2:
        data = np.frombuffer(raw, dtype="<i2").astype(np.float32) / 32768.0
    elif sw == 1:
        data = (np.frombuffer(raw, dtype=np.uint8).astype(np.float32) - 128.0) / 128.0
    elif sw == 4:
        data = np.frombuffer(raw, dtype="<i4").astype(np.float32) / 2147483648.0
    else:
        raise ValueError(f"unsupported wav sample width: {sw}")
    if ch > 1:
        data = data.reshape(-1, ch).mean(axis=1)
    if sr != 16000:
        target = int(round(len(data) * 16000.0 / sr))
        if target > 1 and len(data) > 1:
            xp = np.linspace(0.0, 1.0, len(data), dtype=np.float64)
            x = np.linspace(0.0, 1.0, target, dtype=np.float64)
            data = np.interp(x, xp, data).astype(np.float32)
        sr = 16000
    return data, sr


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


def to_np(value):
    import numpy as np
    if hasattr(value, "detach"):
        value = value.detach().cpu().float().numpy()
    return np.asarray(value, dtype=np.float32).reshape(-1)


def extract_embedding(item):
    if isinstance(item, dict):
        for key in ("spk_embedding", "embedding", "embs", "emb"):
            if key in item and item[key] is not None:
                return to_np(item[key])
        raise KeyError(f"no embedding in result keys: {list(item.keys())}")
    return to_np(item)


class Embedder:
    def __init__(self, model_name="cam++", device="cpu"):
        from funasr import AutoModel  # type: ignore
        self.model = AutoModel(model=model_name, disable_update=True, device=device)

    def embed(self, paths):
        """Embed a list of wav paths -> normalized numpy matrix [n, d]."""
        import numpy as np
        vectors = []
        batch_size = 8
        for at in range(0, len(paths), batch_size):
            chunk = list(paths[at:at + batch_size])
            got = None
            try:
                res = self.model.generate(input=chunk, batch_size=len(chunk))
                if isinstance(res, dict):
                    res = [res]
                if res is not None and len(res) == len(chunk):
                    got = [extract_embedding(item) for item in res]
            except Exception:
                got = None
            if got is None:
                got = []
                for one in chunk:
                    res = self.model.generate(input=[one])
                    if isinstance(res, dict):
                        res = [res]
                    if not res:
                        raise RuntimeError("cam++ returned no result")
                    got.append(extract_embedding(res[0]))
            vectors.extend(got)
        if not vectors:
            return np.zeros((0, 0), dtype=np.float32)
        mat = np.stack(vectors).astype(np.float32)
        norms = np.linalg.norm(mat, axis=1, keepdims=True)
        norms[norms < 1e-8] = 1.0
        return mat / norms


def clusters_from_similarity(sims, threshold, max_speakers):
    n = sims.shape[0]
    clusters = [[i] for i in range(n)]
    while len(clusters) > 1:
        best = (-1e9, -1, -1)
        for a in range(len(clusters)):
            for b in range(a + 1, len(clusters)):
                s = float(sims[clusters[a]][:, clusters[b]].mean())
                if s > best[0]:
                    best = (s, a, b)
        score, a, b = best
        if a < 0:
            break
        if score < threshold and len(clusters) <= max(1, max_speakers):
            break
        clusters[a] = clusters[a] + clusters[b]
        del clusters[b]
    return clusters


def cmd_diarize(args):
    import numpy as np
    t0 = time.time()
    audio_path = args["audio"]
    out = args["out"]
    voices_dir = args["voices_dir"]
    segments = args.get("segments") or []
    if not segments:
        write_json(out, {"ok": False, "error": {"code": "NO_SEGMENTS", "message": "no ASR segments to diarize"}})
        return
    os.makedirs(voices_dir, exist_ok=True)
    sim_threshold = float(args.get("sim_threshold") or 0.55)
    match_threshold = float(args.get("match_threshold") or 0.58)
    max_speakers = int(args.get("max_speakers") or 12)
    min_ref_ms = int(args.get("min_ref_ms") or 1200)
    max_ref_ms = int(args.get("max_ref_ms") or 8000)
    existing = args.get("existing") or []

    emit(0.03, "loading audio")
    samples, sr = read_wav(audio_path)
    total_ms = int(len(samples) * 1000 / sr)

    tmp_dir = tempfile.mkdtemp(prefix="ai-dub-diar-")
    try:
        line_paths = []
        bounds = []
        for idx, seg in enumerate(segments):
            start_ms = max(0, int(seg.get("start_ms") or 0))
            end_ms = min(total_ms, int(seg.get("end_ms") or 0))
            if end_ms - start_ms < 250:
                end_ms = min(total_ms, start_ms + 250)
                start_ms = max(0, end_ms - 250)
            if end_ms <= start_ms:
                end_ms = min(total_ms, start_ms + 200)
            s0 = int(start_ms * sr / 1000)
            s1 = max(s0 + 1, int(end_ms * sr / 1000))
            clip = samples[s0:s1]
            p = os.path.join(tmp_dir, f"line_{idx:04d}.wav")
            write_wav(p, clip, sr)
            line_paths.append(p)
            bounds.append((start_ms, end_ms))

        emit(0.08, "loading cam++")
        embedder = Embedder(str(args.get("model") or "cam++"), str(args.get("device") or "cpu"))
        emit(0.15, f"embedding {len(line_paths)} lines")
        mat = embedder.embed(line_paths)
        if mat.shape[0] != len(line_paths):
            raise RuntimeError("embedding count mismatch")
        sims = mat @ mat.T
        emit(0.55, "clustering speakers")
        clusters = clusters_from_similarity(sims, sim_threshold, max_speakers)

        # order clusters by first appearance for stable numbering
        clusters.sort(key=lambda c: min(c))
        line_cluster = [0] * len(line_paths)
        for cid, members in enumerate(clusters):
            for i in members:
                line_cluster[i] = cid

        # known voices
        existing_ids = []
        existing_refs = []
        existing_vecs = []
        for item in existing:
            try:
                sid = int(item["id"])
                ref = item["ref_wav"]
                if not os.path.isabs(ref):
                    ref = os.path.normpath(os.path.join(voices_dir, "..", ref))
                if not os.path.isfile(ref):
                    ref = os.path.join(voices_dir, os.path.basename(item["ref_wav"]))
                if os.path.isfile(ref):
                    existing_ids.append(sid)
                    existing_refs.append(ref)
            except Exception:
                continue
        if existing_refs:
            emit(0.62, "comparing with known voices")
            ev = embedder.embed(existing_refs)
            existing_vecs = [ev[i] for i in range(ev.shape[0])]

        # cluster centroids
        centroids = []
        for members in clusters:
            c = mat[members].mean(axis=0)
            n = float(np.linalg.norm(c))
            centroids.append(c / n if n > 1e-8 else c)

        # greedy best-match cluster <-> existing speaker
        pairs = []
        for cid, cvec in enumerate(centroids):
            for k, sid in enumerate(existing_ids):
                pairs.append((float(cvec @ existing_vecs[k]), cid, sid))
        pairs.sort(reverse=True)
        assigned = {}
        used_ids = set()
        match_sim = {}
        for score, cid, sid in pairs:
            if score < match_threshold:
                break
            if cid in assigned or sid in used_ids:
                continue
            assigned[cid] = sid
            used_ids.add(sid)
            match_sim[cid] = score

        next_new = (max(existing_ids) + 1) if existing_ids else 1
        cluster_to_speaker = {}
        for cid in range(len(clusters)):
            if cid in assigned:
                cluster_to_speaker[cid] = (assigned[cid], False)
            else:
                cluster_to_speaker[cid] = (next_new, True)
                next_new += 1

        # reference clip per cluster + output
        speakers_out = []
        used_ref_names = set()
        for cid, members in enumerate(clusters):
            sid, is_new = cluster_to_speaker[cid]
            ref_idx = None
            best_len = -1
            for i in members:
                dur = bounds[i][1] - bounds[i][0]
                cand = dur if dur <= max_ref_ms else max(80, max_ref_ms // 2)
                if cand > best_len:
                    best_len = cand
                    ref_idx = i
            start_ms, end_ms = bounds[ref_idx]
            if end_ms - start_ms > max_ref_ms:
                end_ms = start_ms + max_ref_ms
            s0 = int(start_ms * sr / 1000)
            s1 = max(s0 + 1, int(end_ms * sr / 1000))
            ref_name = f"spk{sid}_ref.wav"
            ref_abs = os.path.join(voices_dir, ref_name)
            if is_new or not os.path.isfile(ref_abs):
                write_wav(ref_abs, samples[s0:s1], sr)
            used_ref_names.add(ref_name)
            speakers_out.append({
                "id": sid,
                "is_new": bool(is_new),
                "ref_wav": f"voices/{ref_name}",
                "ref_text": str(segments[ref_idx].get("text") or ""),
                "ref_duration_ms": int((end_ms - start_ms)),
                "lines": len(members),
                "total_ms": int(sum(bounds[i][1] - bounds[i][0] for i in members)),
                "match_similarity": round(float(match_sim.get(cid, 0.0)), 4),
            })

        lines_out = []
        for idx, seg in enumerate(segments):
            sid, _ = cluster_to_speaker[line_cluster[idx]]
            lines_out.append({
                "id": idx,
                "start_ms": bounds[idx][0],
                "end_ms": bounds[idx][1],
                "text": str(seg.get("text") or ""),
                "speaker": sid,
            })
        speakers_out.sort(key=lambda s: s["id"])
        write_json(out, {
            "ok": True,
            "model": str(args.get("model") or "cam++"),
            "cluster_count": len(clusters),
            "speakers": speakers_out,
            "lines": lines_out,
            "elapsed_ms": int((time.time() - t0) * 1000),
        })
        emit(1.0, f"done: {len(clusters)} speakers, {len(lines_out)} lines")
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)


def cmd_compare(args):
    pairs = args.get("pairs") or []
    out = args["out"]
    if not pairs:
        write_json(out, {"ok": True, "model": str(args.get("model") or "cam++"), "results": []})
        return
    paths = []
    for p in pairs:
        paths.append(p["ref"])
        paths.append(p["test"])
    emit(0.05, "loading cam++")
    embedder = Embedder(str(args.get("model") or "cam++"), str(args.get("device") or "cpu"))
    emit(0.2, f"embedding {len(paths)} clips")
    mat = embedder.embed(paths)
    results = []
    for i, p in enumerate(pairs):
        ref_v = mat[2 * i]
        test_v = mat[2 * i + 1]
        results.append({"key": p.get("key"), "cosine": round(float(ref_v @ test_v), 4)})
        emit(0.2 + 0.75 * (i + 1) / len(pairs), f"{i + 1}/{len(pairs)} pairs")
    write_json(out, {"ok": True, "model": str(args.get("model") or "cam++"), "results": results})
    emit(1.0, "done")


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
        cmd = str(args.get("cmd") or "diarize")
        if cmd == "compare":
            cmd_compare(args)
        else:
            cmd_diarize(args)
    except Exception as exc:  # noqa: BLE001
        write_json(out, {"ok": False, "error": {"code": "DIARIZE_ERROR", "message": str(exc)[:800]}})


if __name__ == "__main__":
    main()
