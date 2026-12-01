import {isUpdating} from '../llama-manager/update.mjs';
import {registerPanel} from '../llama-manager/panel.mjs';
import {APP_HOME} from '../llama-manager/lib.mjs';
import http from 'node:http';
import {broadcast,watchClient} from './events.mjs';
import { allowedHost, networkURLs } from './network.mjs';
import { createWorkbench } from './workbench.mjs';
import { readFile, writeFile, mkdir, rename, stat, open } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { Tracker, normalizeSlot, parseMetrics, parseLogLine } from './core.mjs';

const root = path.dirname(fileURLToPath(import.meta.url));
process.chdir(APP_HOME);
const args = process.argv.slice(2);
function option(name, fallback) { const i = args.indexOf(name); return i >= 0 ? args[i + 1] : fallback; }
if (args.includes('--help')) {
  console.log('node server.mjs [--server http://127.0.0.1:8080] [--port 8090] [--host 0.0.0.0] [--log /path/server.log] [--state /path/server-state.json]\nNode.js 22+, no npm install. API key: LLAMA_API_KEY environment variable.'); process.exit(0);
}
const bindHost=option('--host',process.env.MONITOR_HOST||'0.0.0.0');
const port = Number(option('--port', process.env.MONITOR_PORT || '8090'));
if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error('Invalid monitor port');
const dataDir = option('--data-dir', path.join(root, 'data'));
await mkdir(dataDir, { recursive: true });
async function jsonFile(file) { try { return JSON.parse(await readFile(file, 'utf8')); } catch { return null; } }
const savedSettings = await jsonFile(path.join(dataDir, 'settings.json'));
function validServer(value) {
  const url = new URL(value);
  if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password || url.search || url.hash) throw new Error('Нужен адрес HTTP или HTTPS без пароля и параметров.');
  return url.href.replace(/\/$/, '');
}
let upstream = validServer(option('--server', process.env.LLAMA_URL || savedSettings?.server || 'http://127.0.0.1:8080'));
let tracker = new Tracker(await jsonFile(path.join(dataDir, 'statistics.json')) || {});
const clients = new Set();
function changeUpstream(value) { if(validServer(value)===upstream)return; upstream=validServer(value);generation++;tracker=new Tracker();slots=[];model={};metrics={};phase=null;slotsAt=0;health=false;profile=null;logOffset=null;slotsError='';metricsError=''; }
const workbench=createWorkbench({setServer:changeUpstream});
let stopping = false, logPath = option('--log', ''), statePath = option('--state', '');
const autoLog = !logPath;
let health = false, loading = false, healthAt = 0, slotsAt = 0, slots = [], model = {}, metrics = {};
let slotsError = '', metricsError = '', phase = null, profile = null;
let generation = 0, lastSaved = 0, sourceLog = false;
let logOffset = null, logFile = '', logPartial = '', logTasks = new Map();
let lastLogTask = null, logPhaseAt = 0;
let controlState = null, changingContext = false;
const managerScript = path.resolve(root, '../llama-manager/manager.mjs');

async function upstreamRequest(route, timeout, expectedGeneration) {
  const response = await fetch(upstream + route, { headers: process.env.LLAMA_API_KEY ? { Authorization: `Bearer ${process.env.LLAMA_API_KEY}` } : {}, signal: AbortSignal.timeout(timeout), redirect: 'error' });
  if (expectedGeneration !== generation) throw new Error('Connection changed');
  if (!response.ok) throw new Error(`${response.status} ${response.status === 401 ? 'нужен LLAMA_API_KEY' : route}`);
  return response;
}
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
function loop(fn, delay) {
  (async () => { while (!stopping) { try { await fn(); } catch {} if (!stopping) await sleep(delay); } })();
}
loop(async () => {
  const gen = generation;
  try { await upstreamRequest('/health', 2500, gen); health = true; loading = false; }
  catch (error) { if (gen !== generation) return; health = false; loading = String(error).includes('503'); }
  healthAt = Date.now();
}, 2500);
loop(async () => {
  const gen = generation;
  try {
    const raw = await (await upstreamRequest('/slots', 15000, gen)).json();
    if (!Array.isArray(raw) || gen !== generation) return;
    slotsAt = Date.now(); slots = tracker.updateSlots(raw, slotsAt); slotsError = '';
    if (slots.some(slot => slot.busy && slot.generated > 0)) phase = 'generation';
    else if (slots.some(slot => slot.busy)) phase = 'prefill';
    else if (logPhaseAt <= slotsAt) phase = 'idle';
  } catch (error) { if (gen === generation) slotsError = String(error.message); }
}, 750);
loop(async () => {
  const gen = generation;
  try {
    const response = await upstreamRequest('/metrics', 15000, gen);
    const text = await response.text(); if (gen !== generation) return;
    const epoch = response.headers.get('Process-Start-Time-Unix');
    if (epoch) tracker.setEpoch(epoch);
    metrics = parseMetrics(text); tracker.updateMetrics(metrics); metricsError = '';
  } catch (error) { if (gen === generation) metricsError = String(error.message); }
}, 1750);
loop(async () => {
  const gen = generation;
  try {
    const props = await (await upstreamRequest('/props', 3500, gen)).json();
    if (gen !== generation) return;
    const info = await (await upstreamRequest('/v1/models', 3500, gen)).json().catch(() => ({}));
    if (gen !== generation) return;
    model = { name: props.model_path?.split(/[\\/]/).at(-1) || props.model_alias || props.model_name || 'llama.cpp', alias: props.model_alias, quant: props.model_ftype || null,
      maxContext: info.data?.[0]?.meta?.n_ctx_train ?? null,
      capacity: props.default_generation_settings?.n_ctx ?? null, slots: props.total_slots ?? null, build: props.build_info || null };
  } catch {}
}, 12000);

function handleLog(line, replay = false, observedAt = Date.now()) {
  const entry = parseLogLine(line); if (!entry || entry.task < 0) return;
  const key = `${entry.slot}:${entry.task}`;
  let task = logTasks.get(key) || { slot: entry.slot, task: entry.task };
  if (entry.kind === 'start') {
    task = { slot: entry.slot, task: entry.task };
    if (!replay) { phase = 'prefill'; logPhaseAt = Date.now(); lastLogTask = key; }
  }
  if (entry.kind === 'progress') {
    Object.assign(task, { input: entry.input, progress: entry.progress, prefill: entry.prefill, progressAt: observedAt });
    if (!replay) { phase = 'prefill'; logPhaseAt = Date.now(); }
  }
  if (entry.kind === 'prompt') Object.assign(task, { input: entry.input, prefill: entry.prefill });
  if (entry.kind === 'generation') Object.assign(task, { generated: entry.generated, average: entry.average });
  if (entry.kind === 'end') {
    Object.assign(task, { used: entry.used, endedAt: Date.now() });
    if (!replay && (task.average > 0 || task.input > 0)) tracker.recordLogTiming({ generated: 0, ...task });
    if (!replay && lastLogTask === key) { phase = 'idle'; logPhaseAt = Date.now(); }
    logTasks.delete(key); return;
  }
  logTasks.set(key, task);
  if (logTasks.size > 100) logTasks.delete(logTasks.keys().next().value);
}
loop(async () => {
  if (autoLog) {
    const candidates = statePath ? [statePath] : [path.resolve(root, '../llama-launchers/server-state.json'), path.resolve(root, '../llama-diagnostics/server-state.json')];
    let active = null;
    for (const candidate of candidates) {
      const state = await jsonFile(candidate);
      if (state?.stderr && Number(new URL(upstream).port || 80) === Number(state.port || 8080)) { try { const info = await stat(state.stderr); if (!active || info.mtimeMs > active.mtime) active = { ...state, mtime: info.mtimeMs, directory: path.dirname(candidate) }; } catch {} }
    }
    if (active && /^(localhost|127\.0\.0\.1|\[::1\])$/.test(new URL(upstream).hostname)) {
      logPath = active.stderr;
      controlState = active.model && active.executable ? active : null;
      profile = active.config?.includes('generation') ? 'Быстрая генерация' : active.config?.includes('prefill') || active.config === 'recommended-config.json' ? 'Быстрый prefill' : null;
    } else { logPath = ''; controlState = null; }
    if (!logPath && process.platform !== 'win32') {
      const candidate = path.resolve(root, '../llama-launchers/logs/current.log');
      try { await stat(candidate); logPath = candidate; } catch {}
    }
  }
  if (!logPath) { sourceLog = false; return; }
  try {
    const info = await stat(logPath);
    const changed = logFile !== logPath || logOffset === null || info.size < logOffset;
    if (changed) { logFile = logPath; logOffset = Math.max(0, info.size - 262144); logPartial = ''; logTasks.clear(); }
    if (info.size > logOffset) {
      const handle = await open(logPath, 'r');
      try {
        const buffer = Buffer.alloc(Math.min(info.size - logOffset, 1048576));
        const { bytesRead } = await handle.read(buffer, 0, buffer.length, logOffset);
        logOffset += bytesRead;
        const lines = (logPartial + buffer.subarray(0, bytesRead).toString('utf8')).split(/\r?\n/);
        logPartial = lines.pop();
        for (const line of lines) handleLog(line, changed, changed ? info.mtimeMs : Date.now());
      } finally { await handle.close(); }
    }
    sourceLog = true;
  } catch { sourceLog = false; }
}, 1000);

function snapshot() {
  const now = Date.now(), fresh = now - slotsAt < 5000;
  const busy = slots.filter(slot => slot.busy).length;
  let status = !health ? (loading ? 'loading' : 'offline') : phase || (busy ? 'prefill' : 'idle');
  if (health && !fresh && phase !== 'prefill') status = slotsError.startsWith('404') || slotsError.startsWith('501') ? 'unsupported' : 'waiting';
  const used = slots.filter(slot => slot.used !== null);
  const capacity = slots.reduce((sum, slot) => sum + (slot.capacity || 0), 0) || model.capacity;
  const displaySlots = slots.map(slot => {
    const progress = slot.busy && !slot.generated && logTasks.get(`${slot.id}:${slot.task}`);
    if (progress?.progressAt) return { ...slot, input: Math.max(slot.input || 0, progress.input || 0),
      prefill: progress.prefill, progress: progress.progress, progressAt: progress.progressAt };
    const last = !slot.busy && tracker.history.find(row => row.epoch === tracker.epoch && row.slot === slot.id && row.task === slot.task);
    return last ? { ...slot, input: last.input, cached: last.cached, generated: last.generated } : slot;
  });
  return { now, server: upstream, connected: health, status, model, profile,
    current: health && fresh && status === 'generation' ? tracker.current : null,
    minimum: tracker.minimum, maximum: tracker.maximum, since: tracker.since,
    lastAverage: tracker.lastAverage, prefill: tracker.prefill,
    usage: { ...tracker.usage, epoch: tracker.epoch, scope: 'all-server-clients' },
    context: { used: used.length ? used.reduce((sum, slot) => sum + slot.used, 0) : null, capacity },
    slots: displaySlots, activeSlots: busy, queue: metrics.requests_deferred ?? null,
    history: tracker.history.slice(0, 30), series: tracker.series.slice(-180),
    sourceLog, slotsFresh: fresh, lastSlotsAt: slotsAt || null, canControl: Boolean(controlState), changingContext,
    requestedContext: controlState?.arguments?.includes('-c') ? Number(controlState.arguments[controlState.arguments.indexOf('-c') + 1]) : null,
    notices: [slotsError && /40[14]|501/.test(slotsError) ? 'Для живой скорости нужен доступ к /slots. Проверьте параметр --slots и ключ API.' : null,
      metricsError && /40[14]|501/.test(metricsError) ? 'Для средних показателей запустите llama-server с --metrics.' : null,
      health && !fresh && slotsAt ? 'Сервер отвечает, но /slots пока не обновился. Во время длинного prefill это возможно.' : null].filter(Boolean) };
}
async function persist() {
  const file = path.join(dataDir, 'statistics.json');
  await writeFile(file + '.tmp', JSON.stringify(tracker.save(), null, 2)); await rename(file + '.tmp', file);
}
const timer = setInterval(async () => {
  const data = `data: ${JSON.stringify(snapshot())}\n\n`;
  broadcast(clients,data);
  if (Date.now() - lastSaved > 5000) { lastSaved = Date.now(); try { await persist(); } catch {} }
}, 1000);
const files = { '/theme.js':['theme.js','text/javascript; charset=utf-8'], '/workbench.js':['workbench.js','text/javascript; charset=utf-8'], '/workbench.css':['workbench.css','text/css; charset=utf-8'], '/': ['index.html', 'text/html; charset=utf-8'], '/app.js': ['app.js', 'text/javascript; charset=utf-8'], '/style.css': ['style.css', 'text/css; charset=utf-8'] };
const app = http.createServer(async (req, res) => {
  try {
    const host = new URL(`http://${req.headers.host || 'invalid'}`);
    if (!allowedHost(host.hostname) && host.hostname !== bindHost) { res.writeHead(403); res.end(); return; }
    const url = new URL(req.url, host);
    res.setHeader('X-Content-Type-Options', 'nosniff'); res.setHeader('Cache-Control', 'no-store');
    res.setHeader('Content-Security-Policy', "default-src 'self'; connect-src 'self'; style-src 'self'; script-src 'self'; img-src 'self' data:; frame-ancestors 'none'");
    if (req.method === 'POST') {
      if (req.headers.origin && new URL(req.headers.origin).host !== host.host) { res.writeHead(403); res.end(); return; }
      if (!req.headers['content-type']?.startsWith('application/json')) { res.writeHead(415); res.end(); return; }
      let raw = ''; for await (const chunk of req) { raw += chunk; if (raw.length > 65536) { res.writeHead(413); res.end(); return; } }
      if(url.pathname==='/api/workbench/site-stop'){if(await isUpdating())throw Error('Дождитесь завершения обновления Workbench.');if((await workbench.get('state')).jobs.some(j=>j.status==='running'))throw Error('Дождись завершения текущей операции.');res.setHeader('Content-Type','application/json');res.end(JSON.stringify({ok:true}));setTimeout(shutdown,100);return;}
      if (url.pathname.startsWith('/api/workbench/')) { const result=await workbench.post(url.pathname.slice('/api/workbench/'.length), JSON.parse(raw||'{}'));res.setHeader('Content-Type','application/json');res.end(JSON.stringify(result));return; }
      if (url.pathname === '/api/reset') { tracker.reset(); await persist(); }
      else if (url.pathname === '/api/context') {
        const context = JSON.parse(raw).context;
        if (!Number.isInteger(context) || context < 0 || context > 2147483647) throw new Error('Контекст: 0 или положительное целое число.');
        if(workbench.busy())throw new Error('Дождитесь операции управления сервером.');
        if (!controlState) throw new Error('Запустите сервер через общий менеджер, чтобы менять контекст из браузера.');
        if (changingContext) throw new Error('Изменение уже выполняется.');
        changingContext = true;
        try {
          const launchProfile = controlState.config.startsWith('prefill') ? 'prefill' : controlState.config.startsWith('compatible') ? 'compatible' : 'generation';
          await promisify(execFile)(process.execPath, [managerScript, '--start', '--context', String(context), '--profile', launchProfile, '--binary', controlState.executable, '--model', controlState.model, '--port', String(new URL(upstream).port || 80)], { windowsHide: true, timeout: 240000, maxBuffer: 1048576 });
        } finally { changingContext = false; }
      }
      else if (url.pathname === '/api/settings') {
        upstream = validServer(JSON.parse(raw).server); generation++;
        tracker = new Tracker(); slots = []; model = {}; metrics = {}; phase = null;
        slotsAt = 0; health = false; profile = null; logOffset = null; slotsError = ''; metricsError = '';
        await writeFile(path.join(dataDir, 'settings.json'), JSON.stringify({ server: upstream }));
      } else { res.writeHead(404); res.end(); return; }
      res.setHeader('Content-Type', 'application/json'); res.end(JSON.stringify({ ok: true })); return;
    }
    if (req.method !== 'GET') { res.writeHead(405); res.end(); return; }
    if (url.pathname.startsWith('/api/workbench/')) { const result=await workbench.get(url.pathname.slice('/api/workbench/'.length),url);res.setHeader('Content-Type','application/json');res.end(JSON.stringify(result));return; }
    if (url.pathname === '/api/status') { res.setHeader('Content-Type', 'application/json'); res.end(JSON.stringify(snapshot())); return; }
    if (url.pathname === '/api/export') {
      res.setHeader('Content-Type', 'application/json'); res.setHeader('Content-Disposition', 'attachment; filename="llama-monitor.json"');
      res.end(JSON.stringify({ ...snapshot(), statistics: tracker.save() }, null, 2)); return;
    }
    if (url.pathname === '/api/events') {
      watchClient(clients,res);
      res.writeHead(200, { 'Content-Type': 'text/event-stream', Connection: 'keep-alive' });
      res.write(`data: ${JSON.stringify(snapshot())}\n\n`); clients.add(res);
      res.on('close', () => clients.delete(res)); return;
    }
    if (files[url.pathname]) {
      const [name, type] = files[url.pathname]; res.setHeader('Content-Type', type);
      res.end(await readFile(path.join(root, 'dist', name))); return;
    }
    res.writeHead(404); res.end('Not found');
  } catch (error) { if (!res.headersSent) { res.writeHead(400, { 'Content-Type': 'application/json' }); res.end(JSON.stringify({ error: error.message,code:error.code,details:error.details })); } else res.end(); }
});
app.on('error', error => { console.error(error.code === 'EADDRINUSE' ? `Порт ${port} уже занят. Укажите --port 8091.` : error.message); process.exitCode = 1; shutdown(); });
app.listen(port, bindHost, async () => {await registerPanel(port);console.log(`Llama Workbench: ${bindHost}:${port}\nLocal: http://127.0.0.1:${port}\n${networkURLs(port).map(url=>'Network: '+url).join('\n')}\nllama.cpp: ${upstream}\nCtrl+C stops only the panel.`);});
async function shutdown() { if (stopping) return; stopping = true; clearInterval(timer); for (const client of clients) client.end(); try { await persist(); } catch {} app.close(); setTimeout(() => process.exit(process.exitCode || 0), 200).unref(); }
process.on('SIGINT', shutdown); process.on('SIGTERM', shutdown);
