import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const BIN = path.resolve(__dirname, '../target/elysia');
const TRIALS = 7;

function median(arr) {
  const s = [...arr].sort((a, b) => a - b);
  return s[Math.floor(s.length / 2)];
}

function parseKv(text) {
  const out = {};
  for (const m of text.matchAll(/([a-z0-9_]+)=(\d+)/g)) {
    out[m[1]] = Number(m[2]);
  }
  return out;
}

const binSizeBytes = fs.statSync(BIN).size;
const coldStartsMs = [];
const seqOps = [];
const randOps = [];
const flushMs = [];
const compactMs = [];
const hitP50Ns = [];
const hitP99Ns = [];
const missP50Ns = [];
const missP99Ns = [];
const jepsen328Ms = [];
const jepsen991Ms = [];
const jepsen328DurMs = [];
const jepsen991DurMs = [];
let peakRssKb = 0;

function runWithRss(args) {
  const py = [
    'import json, resource, subprocess, sys',
    'p = subprocess.run(sys.argv[1:], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, check=True)',
    'rss = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss',
    'print(json.dumps({"stdout": p.stdout, "rssKb": rss}))',
  ].join('\n');
  const raw = execFileSync('python3', ['-c', py, BIN, ...args], {
    encoding: 'utf8',
    timeout: 60000,
  });
  return JSON.parse(raw);
}

for (let i = 0; i < TRIALS; i++) {
  const t0 = process.hrtime.bigint();
  execFileSync(BIN, ['version'], { encoding: 'utf8', timeout: 10000 });
  const t1 = process.hrtime.bigint();
  coldStartsMs.push(Number(t1 - t0) / 1e6);

  const bRes = runWithRss(['bench']);
  if (bRes.rssKb > peakRssKb) peakRssKb = bRes.rssKb;
  const kv = parseKv(bRes.stdout);
  seqOps.push(256 / (kv.sequential_ns / 1e9));
  randOps.push(256 / (kv.random_ns / 1e9));
  flushMs.push(kv.two_flushes_ns / 1e6);
  compactMs.push(kv.compact_ns / 1e6);
  hitP50Ns.push(kv.hit_p50_ns);
  hitP99Ns.push(kv.hit_p99_ns);
  missP50Ns.push(kv.miss_p50_ns);
  missP99Ns.push(kv.miss_p99_ns);

  const j1 = runWithRss(['jepsen', '328', '10000', '--mem']);
  if (j1.rssKb > peakRssKb) peakRssKb = j1.rssKb;
  jepsen328Ms.push(parseKv(j1.stdout).elapsed_ms);

  const j2 = runWithRss(['jepsen', '991', '10000', '--mem']);
  if (j2.rssKb > peakRssKb) peakRssKb = j2.rssKb;
  jepsen991Ms.push(parseKv(j2.stdout).elapsed_ms);
}

const jd1 = runWithRss(['jepsen', '328', '10000']);
if (jd1.rssKb > peakRssKb) peakRssKb = jd1.rssKb;
jepsen328DurMs.push(parseKv(jd1.stdout).elapsed_ms);

const jd2 = runWithRss(['jepsen', '991', '10000']);
if (jd2.rssKb > peakRssKb) peakRssKb = jd2.rssKb;
jepsen991DurMs.push(parseKv(jd2.stdout).elapsed_ms);

const summary = {
  trials: TRIALS,
  binary_size_bytes: binSizeBytes,
  cold_start_ms_median: Number(median(coldStartsMs).toFixed(3)),
  seq_writes_ops_s_median: Number(median(seqOps).toFixed(2)),
  rand_writes_ops_s_median: Number(median(randOps).toFixed(2)),
  two_flushes_ms_median: Number(median(flushMs).toFixed(3)),
  compact_ms_median: Number(median(compactMs).toFixed(3)),
  hit_p50_ns_median: median(hitP50Ns),
  hit_p99_ns_median: median(hitP99Ns),
  miss_p50_ns_median: median(missP50Ns),
  miss_p99_ns_median: median(missP99Ns),
  jepsen_328_10k_mem_ms_median: median(jepsen328Ms),
  jepsen_991_10k_mem_ms_median: median(jepsen991Ms),
  jepsen_328_10k_durable_ms_single: jepsen328DurMs[0],
  jepsen_991_10k_durable_ms_single: jepsen991DurMs[0],
  peak_rss_kb: peakRssKb,
  rust_readme_baseline: {
    seq_writes_ops_s: 453.69,
    rand_writes_ops_s: 456.11,
    hit_p50_ns: 0,
    hit_p99_ns: 100,
    miss_p50_ns: 100,
    miss_p99_ns: 100,
    two_flushes_ms: 38.641,
    compact_ms: 13.8695,
  },
};

console.log(JSON.stringify(summary, null, 2));
