import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, '..', '..');
const WASM_DIR = path.join(REPO_ROOT, 'assets', 'web');
const MUSIC_DIR = path.join(REPO_ROOT, 'example', 'assets', 'music');
const HARNESS_DART = path.join(__dirname, 'web_memory_perf_harness.dart');

function findChromeExecutable() {
  if (process.env.CHROME_BIN && fs.existsSync(process.env.CHROME_BIN)) {
    return process.env.CHROME_BIN;
  }
  const cacheRoot = path.join(os.homedir(), '.cache', 'ms-playwright');
  if (fs.existsSync(cacheRoot)) {
    const dirs = fs
      .readdirSync(cacheRoot)
      .filter((d) => d.startsWith('chromium-'))
      .sort()
      .reverse();
    for (const d of dirs) {
      const candidate = path.join(cacheRoot, d, 'chrome-linux64', 'chrome');
      if (fs.existsSync(candidate)) {
        return candidate;
      }
    }
  }
  for (const bin of ['google-chrome', 'chromium', 'chromium-browser']) {
    try {
      const resolved = execFileSync('which', [bin], { encoding: 'utf8' }).trim();
      if (resolved) return resolved;
    } catch (_) {}
  }
  throw new Error(
    'Unable to locate Chromium executable. Set CHROME_BIN or install Playwright Chromium.',
  );
}

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.wasm': 'application/wasm',
  '.json': 'application/json; charset=utf-8',
  '.m3u8': 'application/vnd.apple.mpegurl',
  '.ts': 'video/mp2t',
  '.key': 'application/octet-stream',
  '.mp3': 'audio/mpeg',
  '.mp2': 'audio/mpeg',
  '.opus': 'audio/opus',
  '.flac': 'audio/flac',
  '.ogg': 'audio/ogg',
  '.oga': 'audio/ogg',
  '.m4a': 'audio/mp4',
  '.aac': 'audio/aac',
  '.wv': 'audio/x-wavpack',
  '.webm': 'audio/webm',
  '.wav': 'audio/wav',
  '.rf64': 'audio/wav',
  '.w64': 'audio/wav',
  '.bwf': 'audio/wav',
  '.rifx': 'audio/wav',
  '.aif': 'audio/aiff',
  '.aiff': 'audio/aiff',
  '.aifc': 'audio/aiff',
  '.mka': 'audio/x-matroska',
  '.mkv': 'video/x-matroska',
  '.ape': 'audio/x-ape',
  '.caf': 'audio/x-caf',
  '.dsf': 'audio/x-dsf',
};

const BOOTSTRAP_HTML = `<!DOCTYPE html>
<html>
<head><meta charset="utf-8"><title>miniaudio_player Web Memory & Perf Suite</title></head>
<body>
<script>
window.__probe = {
  memories: [],
  workersCreated: 0,
  workersTerminated: 0,
  blobUrlsCreated: 0,
  blobUrlsRevoked: 0,
  errors: [],
};

const OrigMemory = WebAssembly.Memory;
WebAssembly.Memory = function(desc) {
  const m = new OrigMemory(desc);
  window.__probe.memories.push(m);
  return m;
};
WebAssembly.Memory.prototype = OrigMemory.prototype;

const OrigWorker = window.Worker;
window.Worker = function(url, opts) {
  window.__probe.workersCreated++;
  const w = new OrigWorker(url, opts);
  const origTerm = w.terminate.bind(w);
  let termCalled = false;
  w.terminate = function() {
    if (!termCalled) {
      termCalled = true;
      window.__probe.workersTerminated++;
    }
    return origTerm();
  };
  return w;
};
window.Worker.prototype = OrigWorker.prototype;

const origCreateUrl = URL.createObjectURL.bind(URL);
const origRevokeUrl = URL.revokeObjectURL.bind(URL);
URL.createObjectURL = function(obj) {
  window.__probe.blobUrlsCreated++;
  return origCreateUrl(obj);
};
URL.revokeObjectURL = function(url) {
  window.__probe.blobUrlsRevoked++;
  return origRevokeUrl(url);
};

window.addEventListener('error', (e) => window.__probe.errors.push(String(e.message || e)));
window.addEventListener('unhandledrejection', (e) => window.__probe.errors.push(String(e.reason || e)));

window.__benchLog = function(msg) { console.log(msg); };
window.__fetchBytes = async function(url) {
  const res = await fetch(url);
  if (!res.ok) throw new Error('HTTP ' + res.status + ' for ' + url);
  const ab = await res.arrayBuffer();
  return new Uint8Array(ab);
};
window.__fetchText = async function(url) {
  const res = await fetch(url);
  if (!res.ok) throw new Error('HTTP ' + res.status + ' for ' + url);
  return await res.text();
};
window.__trimIdleWorkers = async function(maxKeep) {
  if (typeof window.__miniaudioTrimIdleWorkers === 'function') {
    await window.__miniaudioTrimIdleWorkers(maxKeep);
  }
};

window.__phaseResolvers = new Map();
window.__onBenchPhase = function(name, details) {
  return new Promise((resolve) => {
    window.__phaseResolvers.set(name, resolve);
    console.log('__PHASE_READY__:' + JSON.stringify({ name, details }));
  });
};
window.__releasePhase = function(name) {
  const fn = window.__phaseResolvers.get(name);
  if (fn) {
    window.__phaseResolvers.delete(name);
    fn();
  }
};
window.__onBenchDone = function(summary) {
  console.log('__BENCH_FINISHED__:' + summary);
};
window.__collectPageMetrics = function() {
  let wasmBytes = 0;
  for (const m of window.__probe.memories) {
    try { wasmBytes += m.buffer.byteLength; } catch (_) {}
  }
  const idlePool = Array.isArray(window.__miniaudioIdleWorkers)
    ? window.__miniaudioIdleWorkers.length
    : -1;
  const audioStats = typeof window.__miniaudioDebugAudioStats === 'function'
    ? window.__miniaudioDebugAudioStats()
    : null;
  const pm = performance.memory
    ? {
        usedMB: +(performance.memory.usedJSHeapSize / 1048576).toFixed(2),
        totalMB: +(performance.memory.totalJSHeapSize / 1048576).toFixed(2),
      }
    : null;
  return {
    wasmMB: +(wasmBytes / 1048576).toFixed(2),
    memCount: window.__probe.memories.length,
    workersCreated: window.__probe.workersCreated,
    workersTerminated: window.__probe.workersTerminated,
    workersLiveTracked: window.__probe.workersCreated - window.__probe.workersTerminated,
    idlePool,
    blobCreated: window.__probe.blobUrlsCreated,
    blobRevoked: window.__probe.blobUrlsRevoked,
    blobLeaked: window.__probe.blobUrlsCreated - window.__probe.blobUrlsRevoked,
    audioStats,
    pm,
    errors: window.__probe.errors,
    decoyBootstrapLoaded: Boolean(window.__decoyBootstrapLoaded),
    wasmScriptSrc: typeof window.__miniaudioWasmScriptSrc === 'string'
      ? window.__miniaudioWasmScriptSrc
      : null,
  };
};
</script>
<script src="/harness.js"></script>
<script src="/miniaudio_player/flutter_bootstrap_decoy.js"></script>
</body>
</html>
`;

function resolveMusicPath(prefix, urlPath) {
  const rel = urlPath.slice(prefix.length).replace(/^\/+/, '');
  const resolved = path.resolve(MUSIC_DIR, rel);
  const rootPrefix = MUSIC_DIR.endsWith(path.sep) ? MUSIC_DIR : MUSIC_DIR + path.sep;
  if (resolved !== MUSIC_DIR && !resolved.startsWith(rootPrefix)) {
    return null;
  }
  return resolved;
}

const CORRUPT_PAYLOAD = Buffer.from('NOT_AUDIO_CORRUPT_HEADER_AND_PAYLOAD_'.repeat(16));

function serveFile(req, res, filePath, allowRange = true) {
  if (!filePath || !fs.existsSync(filePath) || fs.statSync(filePath).isDirectory()) {
    res.writeHead(404, {
      'Cross-Origin-Opener-Policy': 'same-origin',
      'Cross-Origin-Embedder-Policy': 'require-corp',
      'Cross-Origin-Resource-Policy': 'same-origin',
      'Cache-Control': 'no-store',
    });
    res.end('Not Found: ' + filePath);
    return;
  }
  const stat = fs.statSync(filePath);
  const ext = path.extname(filePath).toLowerCase();
  const baseHeaders = {
    'Content-Type': MIME[ext] || 'application/octet-stream',
    'Cross-Origin-Opener-Policy': 'same-origin',
    'Cross-Origin-Embedder-Policy': 'require-corp',
    'Cross-Origin-Resource-Policy': 'same-origin',
    'Cache-Control': 'no-store',
  };
  if (allowRange) {
    baseHeaders['Accept-Ranges'] = 'bytes';
    const range = req.headers.range;
    if (range) {
      const m = /bytes=(\d+)-(\d*)/.exec(range);
      if (m) {
        const start = parseInt(m[1], 10);
        const end = m[2] ? Math.min(parseInt(m[2], 10), stat.size - 1) : stat.size - 1;
        if (start >= stat.size || start > end) {
          res.writeHead(416, { ...baseHeaders, 'Content-Range': `bytes */${stat.size}` });
          res.end();
          return;
        }
        res.writeHead(206, {
          ...baseHeaders,
          'Content-Range': `bytes ${start}-${end}/${stat.size}`,
          'Content-Length': end - start + 1,
        });
        const stream = fs.createReadStream(filePath, { start, end });
        res.on('close', () => stream.destroy());
        stream.on('error', () => {
          if (!res.destroyed) res.destroy();
        });
        stream.pipe(res);
        return;
      }
    }
  }
  res.writeHead(200, { ...baseHeaders, 'Content-Length': stat.size });
  const stream = fs.createReadStream(filePath);
  res.on('close', () => stream.destroy());
  stream.on('error', () => {
    if (!res.destroyed) res.destroy();
  });
  stream.pipe(res);
}

function getProcessTreeStats(rootPid) {
  try {
    const pids = fs.readdirSync('/proc').filter((x) => /^\d+$/.test(x));
    const ppidMap = new Map();
    const rssMap = new Map();
    const thrMap = new Map();
    for (const p of pids) {
      try {
        const st = fs.readFileSync(`/proc/${p}/status`, 'utf8');
        const ppidM = /^PPid:\s+(\d+)/m.exec(st);
        const rssM = /^VmRSS:\s+(\d+)\s+kB/m.exec(st);
        const thrM = /^Threads:\s+(\d+)/m.exec(st);
        if (ppidM) {
          const pp = parseInt(ppidM[1], 10);
          if (!ppidMap.has(pp)) ppidMap.set(pp, []);
          ppidMap.get(pp).push(parseInt(p, 10));
        }
        if (rssM) rssMap.set(parseInt(p, 10), parseInt(rssM[1], 10));
        if (thrM) thrMap.set(parseInt(p, 10), parseInt(thrM[1], 10));
      } catch (_) {}
    }
    const queue = [rootPid];
    const seen = new Set();
    let totalKB = 0;
    let totalThreads = 0;
    while (queue.length) {
      const cur = queue.shift();
      if (seen.has(cur)) continue;
      seen.add(cur);
      totalKB += rssMap.get(cur) || 0;
      totalThreads += thrMap.get(cur) || 0;
      for (const ch of ppidMap.get(cur) || []) queue.push(ch);
    }
    return { rssMB: +(totalKB / 1024).toFixed(1), threads: totalThreads };
  } catch (_) {
    return { rssMB: -1, threads: 0 };
  }
}

const workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'map_web_test_'));
const harnessJsPath = path.join(workDir, 'harness.js');
const profileDir = path.join(workDir, 'chrome_profile');

let chrome = null;
let server = null;
let ws = null;
const tarpitEvents = [];

try {
  console.log('[TEST] Generating native analysis ground-truth JSON...');
  const gtOut = execFileSync(
    'cargo',
    [
      'test',
      '--manifest-path',
      'rust/Cargo.toml',
      '--test',
      'analysis_performance_test',
      'print_web_analysis_ground_truth_json',
      '--',
      '--ignored',
      '--exact',
      '--nocapture',
    ],
    { cwd: REPO_ROOT, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 },
  );
  const gtLine = gtOut
    .split(/\r?\n/)
    .find((line) => line.startsWith('WEB_GROUND_TRUTH_JSON:'));
  if (!gtLine) {
    throw new Error('Failed to locate WEB_GROUND_TRUTH_JSON output from cargo test');
  }
  const groundTruthJson = gtLine.slice('WEB_GROUND_TRUTH_JSON:'.length);
  JSON.parse(groundTruthJson);

  console.log('[TEST] Compiling Dart Web harness ->', harnessJsPath);
  execFileSync(
    'dart',
    ['compile', 'js', '-O2', '-o', harnessJsPath, HARNESS_DART],
    { cwd: REPO_ROOT, stdio: 'inherit' },
  );

  server = http.createServer((req, res) => {
    const urlPath = decodeURIComponent((req.url || '/').split('?')[0]);
    const coopHeaders = {
      'Cross-Origin-Opener-Policy': 'same-origin',
      'Cross-Origin-Embedder-Policy': 'require-corp',
      'Cross-Origin-Resource-Policy': 'same-origin',
      'Cache-Control': 'no-store',
    };
    if (urlPath === '/' || urlPath === '/index.html') {
      res.writeHead(200, {
        ...coopHeaders,
        'Content-Type': 'text/html; charset=utf-8',
      });
      res.end(BOOTSTRAP_HTML);
      return;
    }
    if (urlPath === '/ground-truth.json') {
      res.writeHead(200, {
        ...coopHeaders,
        'Content-Type': 'application/json; charset=utf-8',
        'Content-Length': Buffer.byteLength(groundTruthJson),
      });
      res.end(groundTruthJson);
      return;
    }
    if (urlPath === '/harness.js') {
      return serveFile(req, res, harnessJsPath);
    }
    if (urlPath === '/miniaudio_player/flutter_bootstrap_decoy.js') {
      const decoyJs = 'window.__decoyBootstrapLoaded = true;\n';
      res.writeHead(200, {
        ...coopHeaders,
        'Content-Type': 'application/javascript; charset=utf-8',
        'Content-Length': Buffer.byteLength(decoyJs),
      });
      res.end(decoyJs);
      return;
    }
    if (urlPath.endsWith('/miniaudio_player.js')) {
      return serveFile(req, res, path.join(WASM_DIR, 'miniaudio_player.js'));
    }
    if (urlPath.endsWith('/miniaudio_player_bg.wasm')) {
      return serveFile(req, res, path.join(WASM_DIR, 'miniaudio_player_bg.wasm'));
    }
    if (urlPath === '/error-404.mp3') {
      res.writeHead(404, { ...coopHeaders, 'Content-Type': 'text/plain; charset=utf-8' });
      res.end('Simulated HTTP 404 Not Found');
      return;
    }
    if (urlPath === '/error-500.mp3') {
      res.writeHead(500, { ...coopHeaders, 'Content-Type': 'text/plain; charset=utf-8' });
      res.end('Simulated HTTP 500 Internal Server Error');
      return;
    }
    if (urlPath === '/error-corrupt.mp3') {
      res.writeHead(200, {
        ...coopHeaders,
        'Content-Type': 'audio/mpeg',
        'Accept-Ranges': 'bytes',
        'Content-Length': CORRUPT_PAYLOAD.length,
      });
      res.end(CORRUPT_PAYLOAD);
      return;
    }
    if (urlPath === '/error-tarpit-hdr.mp3' || urlPath === '/error-tarpit-body.mp3') {
      const t0 = Date.now();
      let settled = false;
      const finish = (completedBy) => {
        if (settled) return;
        settled = true;
        clearTimeout(tarpitTimer);
        tarpitEvents.push({
          path: urlPath,
          abortMs: Date.now() - t0,
          completedBy,
        });
      };
      const tarpitTimer = setTimeout(() => {
        finish('timeout_30s');
        try {
          if (!res.headersSent) {
            res.writeHead(504, { ...coopHeaders, 'Content-Type': 'text/plain' });
          }
          if (!res.destroyed) res.end('Tarpit 30s timeout');
        } catch (_) {}
      }, 30000);
      req.on('aborted', () => finish('client_abort'));
      res.on('close', () => {
        if (!res.writableEnded) finish('client_abort');
      });
      if (urlPath === '/error-tarpit-body.mp3') {
        res.writeHead(200, {
          ...coopHeaders,
          'Content-Type': 'audio/mpeg',
          'Accept-Ranges': 'bytes',
          'Content-Length': 10 * 1024 * 1024,
        });
        res.write(Buffer.alloc(1024, 0));
      }
      return;
    }
    if (urlPath.startsWith('/no-range/')) {
      const filePath = resolveMusicPath('/no-range/', urlPath);
      return serveFile(req, res, filePath, false);
    }
    if (urlPath.startsWith('/music/')) {
      const filePath = resolveMusicPath('/music/', urlPath);
      return serveFile(req, res, filePath, true);
    }
    res.writeHead(404, coopHeaders);
    res.end('Not found');
  });

  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  const port = server.address().port;
  const baseUrl = `http://127.0.0.1:${port}/`;

  const chromeBin = findChromeExecutable();
  chrome = spawn(
    chromeBin,
    [
      '--headless=new',
      '--no-sandbox',
      '--disable-gpu',
      '--remote-debugging-port=0',
      '--autoplay-policy=no-user-gesture-required',
      '--enable-precise-memory-info',
      '--js-flags=--expose-gc',
      `--user-data-dir=${profileDir}`,
      'about:blank',
    ],
    { stdio: ['ignore', 'pipe', 'pipe'] },
  );

  const wsEndpoint = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('Chrome DevTools timeout')), 15000);
    chrome.stderr.on('data', (chunk) => {
      const m = /DevTools listening on (ws:\/\/[^\s]+)/.exec(chunk.toString());
      if (m) {
        clearTimeout(timer);
        resolve(m[1]);
      }
    });
  });

  const debugPort = new URL(wsEndpoint).port;
  const targets = await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json();
  const pageTarget = targets.find((t) => t.type === 'page') || targets[0];

  ws = new WebSocket(pageTarget.webSocketDebuggerUrl);
  await new Promise((r) => ws.addEventListener('open', r, { once: true }));

  let msgId = 1;
  const pending = new Map();
  const eventHandlers = [];
  ws.addEventListener('message', (ev) => {
    const data = JSON.parse(ev.data);
    if (data.id && pending.has(data.id)) {
      const { resolve, reject } = pending.get(data.id);
      pending.delete(data.id);
      if (data.error) reject(new Error(JSON.stringify(data.error)));
      else resolve(data.result);
    } else {
      for (const h of eventHandlers) h(data);
    }
  });

  function cdp(method, params = {}) {
    const id = msgId++;
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      ws.send(JSON.stringify({ id, method, params }));
    });
  }

  await cdp('Runtime.enable');
  await cdp('Page.enable');
  await cdp('Performance.enable');
  await cdp('HeapProfiler.enable');

  let finishedResolve;
  const finishedPromise = new Promise((r) => (finishedResolve = r));
  const snapshots = new Map();
  const pageExceptions = [];

  async function sampleNow() {
    await cdp('HeapProfiler.collectGarbage');
    await cdp('Runtime.evaluate', { expression: 'if (typeof gc === "function") gc();' });
    await new Promise((r) => setTimeout(r, 60));
    const evalRes = await cdp('Runtime.evaluate', {
      expression: 'JSON.stringify(window.__collectPageMetrics())',
      returnByValue: true,
    });
    const pageM = JSON.parse(evalRes.result.value);
    const perfRes = await cdp('Performance.getMetrics');
    const perfMap = Object.fromEntries(perfRes.metrics.map((m) => [m.name, m.value]));
    const allTargets = await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json();
    const workerTargets = allTargets.filter(
      (t) => t.type === 'worker' || t.type === 'shared_worker',
    ).length;
    const tree = getProcessTreeStats(chrome.pid);
    return {
      wasmMB: pageM.wasmMB,
      jsHeapMB: +(perfMap.JSHeapUsedSize / 1048576).toFixed(2),
      rssMB: tree.rssMB,
      osThreads: tree.threads,
      cdpWorkers: workerTargets,
      wCreated: pageM.workersCreated,
      wTerm: pageM.workersTerminated,
      wLiveTracked: pageM.workersLiveTracked,
      idlePool: pageM.idlePool,
      blobLeak: pageM.blobLeaked,
      underruns: pageM.audioStats ? pageM.audioStats.underruns : -1,
      backend: pageM.audioStats ? pageM.audioStats.backend : '-',
      crossOriginIsolated: pageM.audioStats ? pageM.audioStats.crossOriginIsolated : false,
      errors: pageM.errors || [],
      decoyBootstrapLoaded: Boolean(pageM.decoyBootstrapLoaded),
      wasmScriptSrc: pageM.wasmScriptSrc || null,
    };
  }

  eventHandlers.push(async (msg) => {
    if (msg.method === 'Runtime.exceptionThrown') {
      const det = JSON.stringify(msg.params.exceptionDetails);
      pageExceptions.push(det);
      console.error('[PAGE EXCEPTION]', det);
    }
    if (msg.method === 'Runtime.consoleAPICalled') {
      const text = (msg.params.args || [])
        .map((a) => a.value ?? a.description ?? '')
        .join(' ');
      if (text.startsWith('__PHASE_READY__:')) {
        const payload = JSON.parse(text.slice('__PHASE_READY__:'.length));
        try {
          const row = await sampleNow();
          row.details = payload.details || '';
          snapshots.set(payload.name, row);
          console.log(
            `[SNAP] ${payload.name.padEnd(28)} | WASM=${String(row.wasmMB).padStart(6)} MiB | JSHeap=${String(row.jsHeapMB).padStart(5)} MiB | RSS=${String(row.rssMB).padStart(6)} MiB | Thr=${String(row.osThreads).padStart(3)} | W(cdp=${row.cdpWorkers},new=${row.wCreated},term=${row.wTerm},idle=${row.idlePool}) | BlobLeak=${row.blobLeak} | UR=${row.underruns} | ${payload.details}`,
          );
        } catch (err) {
          console.error('[SNAP ERR]', err);
        } finally {
          await cdp('Runtime.evaluate', {
            expression: `window.__releasePhase(${JSON.stringify(payload.name)})`,
          });
        }
      } else if (text.startsWith('__BENCH_FINISHED__:')) {
        finishedResolve(text.slice('__BENCH_FINISHED__:'.length));
      } else {
        if (text.includes('[WASM_WORKER]')) {
          pageExceptions.push(text);
        }
        if (
          text.includes('[WASM_WORKER]') ||
          text.includes('[WEB_BENCH]') ||
          text.includes('ERROR') ||
          text.includes('panic') ||
          text.includes('Out of memory')
        ) {
          console.log('[CONSOLE]', text);
        }
      }
    }
  });

  await cdp('Page.navigate', { url: baseUrl });
  let benchTimeoutId = null;
  const summary = await Promise.race([
    finishedPromise,
    new Promise((_, rej) => {
      benchTimeoutId = setTimeout(
        () => rej(new Error('Web memory & perf test timed out after 300s')),
        300000,
      );
    }),
  ]).finally(() => {
    if (benchTimeoutId !== null) clearTimeout(benchTimeoutId);
  });

  if (!summary.startsWith('WEB_BENCH_OK')) {
    throw new Error(`Harness failed: ${summary}`);
  }

  // Sample underruns twice 1.5s apart after all players are disposed to assert zero post-dispose underruns.
  const urSample1 = await sampleNow();
  await new Promise((r) => setTimeout(r, 1500));
  const urSample2 = await sampleNow();
  const postDisposeUnderrunDelta = urSample2.underruns - urSample1.underruns;

  const assert = (cond, msg) => {
    if (!cond) {
      throw new Error(`ASSERTION FAILED: ${msg}`);
    }
  };

  const sNew = snapshots.get('01b_after_new_player');
  const sPlay = snapshots.get('01d_after_play');
  const sAll28 = snapshots.get('02_all_28_formats_dsp');
  const sErrTorture = snapshots.get('03b_error_torture_switches');
  const sSfx2 = snapshots.get('04a_sfx_cycle_2');
  const sSfx6 = snapshots.get('04b_sfx_cycle_6_cleared');
  const sAnalyze = snapshots.get('06_analyzeAudio_parity');
  const sChurn = snapshots.get('08a_after_12_churn_settled');
  const sAutoTrim = snapshots.get('08b_after_5s_auto_trim');
  const sManualTrim = snapshots.get('08c_after_manual_trim_0');
  const sConc = snapshots.get('09a_3_concurrent_players');
  const sConcDisp = snapshots.get('09b_after_3_disposed');

  assert(Boolean(sAll28), 'Missing 02_all_28_formats_dsp phase snapshot');
  assert(Boolean(sErrTorture), 'Missing 03b_error_torture_switches phase snapshot');
  assert(Boolean(sAnalyze), 'Missing 06_analyzeAudio_parity phase snapshot');
  assert(
    tarpitEvents.some((e) => e.path === '/error-tarpit-hdr.mp3') &&
      tarpitEvents.some((e) => e.path === '/error-tarpit-body.mp3'),
    `Expected both tarpit endpoints to be exercised, got ${JSON.stringify(tarpitEvents)}`,
  );
  for (const tp of tarpitEvents) {
    assert(
      tp.completedBy === 'client_abort' && tp.abortMs < 3500,
      `Tarpit request was not aborted promptly: ${JSON.stringify(tp)}`,
    );
  }

  assert(pageExceptions.length === 0, `Uncaught page exceptions: ${pageExceptions.join('; ')}`);
  assert(urSample2.errors.length === 0, `Window/promise errors: ${urSample2.errors.join('; ')}`);
  assert(urSample2.crossOriginIsolated === true, 'Expected crossOriginIsolated === true');
  assert(
    urSample2.decoyBootstrapLoaded === true,
    'Expected decoy /miniaudio_player/flutter_bootstrap_decoy.js to execute on window',
  );
  assert(
    typeof urSample2.wasmScriptSrc === 'string' &&
      urSample2.wasmScriptSrc.endsWith('/miniaudio_player.js'),
    `Expected window.__miniaudioWasmScriptSrc to end with /miniaudio_player.js, got: ${urSample2.wasmScriptSrc}`,
  );
  assert(
    urSample2.blobLeak === sNew.blobLeak && sNew.blobLeak <= 6,
    `Per-cycle Blob URL leak detected: startup=${sNew.blobLeak}, end=${urSample2.blobLeak}`,
  );

  assert(sNew.wasmMB <= 24, `new MiniaudioPlayer WASM=${sNew.wasmMB} MiB > 24 MiB (was 42.63 MiB)`);
  assert(sPlay.wasmMB <= 52, `single player play WASM=${sPlay.wasmMB} MiB > 52 MiB (was 73.00 MiB)`);
  assert(sPlay.cdpWorkers <= 20, `single player workers=${sPlay.cdpWorkers} > 20 (was 21)`);

  assert(
    sSfx6.wasmMB <= 240,
    `SFX 6-cycle WASM=${sSfx6.wasmMB} MiB > 240 MiB (was 606.13 MiB)`,
  );
  assert(
    sSfx6.wasmMB - sSfx2.wasmMB <= 32,
    `SFX linear growth cycle 2->6 too high: ${sSfx2.wasmMB} -> ${sSfx6.wasmMB} MiB`,
  );

  assert(sAutoTrim.idlePool <= 2, `5s auto-trim left idlePool=${sAutoTrim.idlePool} > 2`);
  assert(sManualTrim.idlePool === 0, `manual trim(0) left idlePool=${sManualTrim.idlePool} != 0`);
  assert(
    sManualTrim.cdpWorkers <= 10,
    `workers after trim(0) cdpWorkers=${sManualTrim.cdpWorkers} > 10 (was 30)`,
  );
  assert(
    sChurn.wasmMB <= 240,
    `12-cycle churn WASM grew unexpectedly: ${sChurn.wasmMB} MiB`,
  );
  assert(
    sConc.wasmMB - sManualTrim.wasmMB <= 60 && sConcDisp.cdpWorkers <= sManualTrim.cdpWorkers,
    `3 concurrent players cleanup check failed: concWASM=${sConc.wasmMB}, baseTrim=${sManualTrim.wasmMB}, afterCdpW=${sConcDisp.cdpWorkers} > ${sManualTrim.cdpWorkers}`,
  );
  assert(
    postDisposeUnderrunDelta === 0,
    `Post-dispose AudioWorklet underruns still climbing: delta=${postDisposeUnderrunDelta} (${urSample1.underruns} -> ${urSample2.underruns})`,
  );

  console.log('\n=== WEB MEMORY & PERF ASSERTIONS PASSED ===');
  console.log(
    JSON.stringify(
      {
        summary,
        postDisposeUnderrunDelta,
        startupNewPlayerWasmMB: sNew.wasmMB,
        startupPlayWasmMB: sPlay.wasmMB,
        startupPlayWorkers: sPlay.cdpWorkers,
        all28FormatsDetails: sAll28.details,
        errorTortureDetails: sErrTorture.details,
        tarpitAborts: tarpitEvents,
        analyzeParityDetails: sAnalyze.details,
        sfxCycle2WasmMB: sSfx2.wasmMB,
        sfxCycle6WasmMB: sSfx6.wasmMB,
        churn12WasmMB: sChurn.wasmMB,
        autoTrimIdlePool: sAutoTrim.idlePool,
        afterTrimWorkers: sManualTrim.cdpWorkers,
        concurrent3WasmMB: sConc.wasmMB,
        after3DisposeWorkers: sConcDisp.cdpWorkers,
      },
      null,
      2,
    ),
  );
} finally {
  if (ws) try { ws.close(); } catch (_) {}
  if (chrome) try { chrome.kill('SIGTERM'); } catch (_) {}
  if (server) {
    try { server.closeAllConnections?.(); } catch (_) {}
    try { server.close(); } catch (_) {}
  }
  fs.rmSync(workDir, { recursive: true, force: true });
}
