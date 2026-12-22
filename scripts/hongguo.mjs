#!/usr/bin/env node
// Hongguo (hongguoduanju.com) metadata + playback helper for ai-dub.
//
// Thin wrapper around the Apache-2.0 `openhongguo` Node SDK (anonymous device SDK).
// All commands speak JSON files so the Rust side never has to quote or parse stdout.
//
//   node hongguo.mjs --args <args.json> --out <out.json> [--profile <device-profile.json>]
//
// args.json: { "cmd": "search"|"series"|"episodes"|"resolve", ... }
// Progress lines are printed to stdout as:  PROGRESS {"progress":0.5,"message":"..."}
// The result file always contains { "ok": true, ... } or { "ok": false, "error": {...} }.
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

// Load openhongguo either from the scripts/ folder (dev) or from the custom install
// location passed by the app as AI_DUB_NODE_MODULES (e.g. <install_dir>/node/node_modules).
async function loadOpenhongguo() {
  const custom = process.env.AI_DUB_NODE_MODULES;
  if (custom) {
    const entry = path.join(custom, "openhongguo", "index.js");
    if (fs.existsSync(entry)) return await import(pathToFileURL(entry).href);
  }
  try {
    return await import("openhongguo");
  } catch (e) {
    if (!custom) {
      throw Object.assign(
        new Error("openhongguo is not installed — run `npm install` in scripts/ or use the app's dependency setup"),
        { code: "OPENHONGGUO_MISSING" },
      );
    }
    throw e;
  }
}

function parseArgv(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a.startsWith("--")) {
      const key = a.slice(2);
      const next = argv[i + 1];
      if (next === undefined || next.startsWith("--")) out[key] = true;
      else { out[key] = next; i++; }
    }
  }
  return out;
}

function writeJson(file, value) {
  fs.mkdirSync(path.dirname(path.resolve(file)), { recursive: true });
  const tmp = `${file}.tmp-${process.pid}`;
  fs.writeFileSync(tmp, JSON.stringify(value, null, 2), "utf8");
  fs.renameSync(tmp, file);
}

function progress(p, message) {
  process.stdout.write(`PROGRESS ${JSON.stringify({ progress: Math.max(0, Math.min(1, p)), message: message || "" })}\n`);
}

function cleanText(value) {
  return typeof value === "string" ? value : "";
}

function mapSeries(s) {
  return {
    id: String(s.id ?? ""),
    title: cleanText(s.title),
    description: cleanText(s.description),
    cover_url: cleanText(s.cover_url),
    episode_count: Number(s.episode_count) || 0,
    status: s.status ?? null,
    content_type: s.content_type ?? null,
    platform: s.platform ?? null,
    is_multi_season: Boolean(s.is_multi_season),
    season_index: s.season_index ?? null,
    right_text: cleanText(s.right_text),
    labels: Array.isArray(s.subtitles) ? s.subtitles.map(String) : [],
  };
}

function mapEpisode(e) {
  return {
    id: String(e.id ?? ""),
    series_id: String(e.series_id ?? ""),
    number: Number(e.number) || 0,
    title: cleanText(e.title),
    playable: e.playable !== false,
    vertical: Boolean(e.vertical),
    cover_url: cleanText(e.cover_url),
  };
}

async function listAllEpisodes(client, seriesId) {
  const items = [];
  const seen = new Set();
  let cursor;
  for (let page = 0; page < 50; page++) {
    const res = await client.listEpisodes(seriesId, cursor ? { cursor, pageSize: 200 } : { pageSize: 200 });
    const batch = Array.isArray(res?.items) ? res.items : [];
    for (const ep of batch) {
      const id = String(ep?.id ?? "");
      if (!id || seen.has(id)) continue;
      seen.add(id);
      items.push(ep);
    }
    const hasMore = Boolean(res?.has_more ?? res?.hasMore);
    cursor = res?.next_cursor ?? res?.nextCursor;
    if (!hasMore || !cursor) break;
    progress(0.2 + 0.1 * page, `episode list page ${page + 2}`);
  }
  items.sort((a, b) => (Number(a.number) || 0) - (Number(b.number) || 0));
  return items;
}

async function run() {
  const argv = parseArgv(process.argv.slice(2));
  const argsFile = argv.args;
  const outFile = argv.out;
  if (!argsFile || !outFile) {
    process.stderr.write("usage: node hongguo.mjs --args <args.json> --out <out.json> [--profile <file>]\n");
    process.exit(2);
  }
  const args = JSON.parse(fs.readFileSync(argsFile, "utf8"));
  const profile = argv.profile || args.profile || undefined;
  const options = {
    timeoutMs: Number(args.timeout_ms) || 25000,
    retryAttempts: 2,
    deviceResets: args.device_resets !== undefined ? Number(args.device_resets) : 1,
  };
  if (profile) options.profile = profile;
  if (process.env.AI_DUB_DEBUG) {
    options.log = (m) => process.stderr.write(`[openhongguo] ${String(m).slice(0, 300)}\n`);
  }

  try {
    const { createClient } = await loadOpenhongguo();
    const client = await createClient(options);
    const cmd = String(args.cmd || "");
    if (cmd === "search") {
      progress(0.2, "searching");
      const page = await client.search(String(args.query || ""), { pageSize: Number(args.page_size) || 20 });
      const items = (page?.items || []).map((x) => ({
        id: String(x.id ?? ""),
        title: cleanText(x.title),
        description: cleanText(x.description),
        cover_url: cleanText(x.cover_url),
        episode_count: Number(x.episode_count) || 0,
      }));
      writeJson(outFile, { ok: true, items });
    } else if (cmd === "series" || cmd === "episodes") {
      const seriesId = String(args.series_id || "");
      if (!/^\d{1,30}$/.test(seriesId)) throw Object.assign(new Error("invalid series_id"), { code: "INVALID_OPTIONS" });
      progress(0.15, "loading series");
      const s = await client.getSeries(seriesId);
      progress(0.45, "loading episodes");
      const eps = await listAllEpisodes(client, seriesId);
      const payload = { ok: true, series: mapSeries(s), episodes: eps.map(mapEpisode) };
      if (cmd === "episodes") delete payload.series;
      writeJson(outFile, payload);
    } else if (cmd === "resolve") {
      const episodeId = String(args.episode_id || "");
      if (!/^\d{1,30}$/.test(episodeId)) throw Object.assign(new Error("invalid episode_id"), { code: "INVALID_OPTIONS" });
      progress(0.2, "resolving playback model");
      const r = await client.resolvePlayback(episodeId);
      const pb = r.playback || {};
      const streams = (pb.streams || []).map((st) => ({
        definition: cleanText(st.definition),
        quality: cleanText(st.quality),
        codec: cleanText(st.codec),
        width: Number(st.width) || 0,
        height: Number(st.height) || 0,
        bitrate: Number(st.bitrate) || 0,
        size: Number(st.size) || 0,
        url: cleanText(st.url),
        backup_url: cleanText(st.backup_url),
        hls: Boolean(st.hls),
        dash: Boolean(st.dash),
        protected: Boolean(st.protected),
        encryption: cleanText(st.encryption),
      }));
      writeJson(outFile, {
        ok: true,
        protected: Boolean(pb.protected),
        duration_seconds: Number(pb.duration_seconds) || 0,
        streams,
        content_key: r.contentKey?.key || null,
        content_key_version: r.contentKey?.version || null,
        content_key_error: r.contentKeyError ? { code: r.contentKeyError.code || "", message: String(r.contentKeyError.message || "") } : null,
      });
    } else {
      throw Object.assign(new Error(`unknown cmd: ${cmd}`), { code: "INVALID_OPTIONS" });
    }
  } catch (e) {
    writeJson(outFile, {
      ok: false,
      error: {
        code: String(e?.code || "ERROR"),
        message: String(e?.message || e).slice(0, 600),
        retryable: Boolean(e?.retryable),
      },
    });
  }
}

run().then(() => process.exit(0)).catch((e) => {
  process.stderr.write(String(e?.stack || e) + "\n");
  process.exit(1);
});
