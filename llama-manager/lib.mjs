import {synchronizeLaunch} from './launch-config.mjs';
import {parallelDownload} from './parallel-download.mjs';
import { spawn, execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { access, readFile, writeFile, mkdir, rename, stat, statfs, readdir, readlink, open, unlink } from 'node:fs/promises';
import { createReadStream, createWriteStream } from 'node:fs';
import { pipeline } from 'node:stream/promises';
import { Readable } from 'node:stream';
import { createHash } from 'node:crypto';
import path from 'node:path';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
export const ROOT = path.dirname(fileURLToPath(import.meta.url));
export const APP_HOME = path.resolve(ROOT, '..');
export const appPath = value => path.resolve(APP_HOME, String(value));
export function portableValue(value,encode=false,home=APP_HOME){
 if(typeof value==='string'){const marker='$WORKBENCH_HOME';if(!encode)return value===marker?home:value.startsWith(marker+'/')?path.resolve(home,value.slice(marker.length+1)):value;if(!path.isAbsolute(value))return value;const relative=path.relative(home,value);return relative===''?marker:relative!=='..'&&!relative.startsWith('..'+path.sep)&&!path.isAbsolute(relative)?marker+'/'+relative.split(path.sep).join('/'):value;}
 if(Array.isArray(value))return value.map(v=>portableValue(v,encode,home));if(value&&typeof value==='object')return Object.fromEntries(Object.entries(value).map(([k,v])=>[k,portableValue(v,encode,home)]));return value;
}
export const DATA = process.env.LLAMA_MANAGER_DATA || path.join(ROOT, 'data');
export const LAUNCHERS = process.env.LLAMA_LAUNCHERS || path.resolve(ROOT, '../llama-launchers');
const exec = promisify(execFile);
export const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
export async function exists(file) { try { await access(file); return true; } catch { return false; } }
export async function readJson(file) { try { return JSON.parse((await readFile(file, 'utf8')).replace(/^\uFEFF/, '')); } catch { return null; } }
export async function saveJson(file, value) { await mkdir(path.dirname(file), { recursive: true }); await writeFile(file + '.tmp', JSON.stringify(value, null, 2)); await rename(file + '.tmp', file); }
export function cleanPath(input) { return path.resolve(APP_HOME,input.trim().replace(/^"|"$/g, '').replace(/^~(?=$|[\\/])/, APP_HOME)); }
export async function which(name) {
  try { const { stdout } = await exec(process.platform === 'win32' ? 'where.exe' : 'which', [name], { windowsHide: true }); return stdout.trim().split(/\r?\n/)[0]; } catch { return null; }
}
export async function defaultSettings() {
  const executable=process.platform==='win32'?'llama-server.exe':'llama-server';
  const candidates=[path.join(APP_HOME,'bin',executable),path.join(APP_HOME,executable)];
  const server=(await Promise.all(candidates.map(async item=>await exists(item)?item:null))).find(Boolean)||await which('llama-server')||'';
  return { server, model: '', modelDirs: [path.join(APP_HOME,'models')], downloadDir: path.join(APP_HOME, 'models'),
    context: 4096, threads: Math.max(1, os.availableParallelism()), port: 8080,
    profile: 'universal', backend: 'auto', source: 'prism', installDir: path.join(APP_HOME, 'installed'), monitorPort: 8090, downloadConnections:8 };
}
export async function settings() {
  const saved = portableValue(await readJson(path.join(DATA, 'settings.json')));
  if(saved?.installDir===path.join(DATA,'installed'))saved.installDir=path.join(APP_HOME,'installed');
  const cfg = { ...await defaultSettings(), ...saved };
  if (!cfg.model) { const files = await models(cfg.modelDirs); cfg.model = files.find(item => /PQ2_0\.gguf$/i.test(item)) || files.find(item => !/mmproj|mtp|draft/i.test(item)) || ''; }
  return synchronizeLaunch(cfg);
}
export async function saveSettings(cfg) { await saveJson(path.join(DATA, 'settings.json'), portableValue(cfg,true)); }
export function contextChoices(maximum) {
  const max = Number.isInteger(maximum) && maximum > 0 ? maximum : 1048576;
  const values = [];
  for (let value = 1024; value <= max; value *= 2) values.push(value);
  if (maximum > 0 && !values.includes(maximum)) values.push(maximum);
  return values;
}
export async function modelContext(file) {
  let handle;
  try {
    handle = await open(file, 'r');
    const buffer = Buffer.alloc(65536); const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
    const data = buffer.subarray(0, bytesRead);
    if (data.toString('ascii', 0, 4) !== 'GGUF' || data.readUInt32LE(4) < 2) return null;
    const count = Number(data.readBigUInt64LE(16)); let offset = 24;
    const sizes = { 0: 1, 1: 1, 2: 2, 3: 2, 4: 4, 5: 4, 6: 4, 7: 1, 10: 8, 11: 8, 12: 8 };
    function string() { const n = Number(data.readBigUInt64LE(offset)); offset += 8; if (offset + n > data.length) throw new Error('header'); const s = data.toString('utf8', offset, offset + n); offset += n; return s; }
    function skip(type) {
      if (sizes[type]) { offset += sizes[type]; return; }
      if (type === 8) { string(); return; }
      if (type === 9) { const element = data.readUInt32LE(offset); const n = Number(data.readBigUInt64LE(offset + 4)); offset += 12; if (sizes[element]) offset += sizes[element] * n; else for (let i = 0; i < n; i++) skip(element); return; }
      throw new Error('type');
    }
    for (let i = 0; i < count && offset < data.length; i++) {
      const key = string(), type = data.readUInt32LE(offset); offset += 4;
      if (key.endsWith('.context_length') && (type === 4 || type === 10)) {
        const value = type === 4 ? data.readUInt32LE(offset) : Number(data.readBigUInt64LE(offset));
        return Number.isSafeInteger(value) && value > 0 ? value : null;
      }
      skip(type);
    }
  } catch {} finally { if (handle) await handle.close(); }
  return null;
}
export async function configurationFingerprint(cfg) {
  const [m, b] = await Promise.all([stat(cfg.model), stat(cfg.server)]);
  return createHash('sha256').update(JSON.stringify([cfg.model,m.size,m.mtimeMs,cfg.server,b.size,b.mtimeMs,process.platform,os.release(),cfg.context,cfg.threads,cfg.backend,cfg.profile,cfg.launch,os.cpus()[0]?.model])).digest('hex');
}
export async function models(dirs) {
  const found = new Set();
  async function visit(dir, depth) {
    if (depth > 4) return;
    let entries; try { entries = await readdir(dir, { withFileTypes: true }); } catch { return; }
    for (const entry of entries) {
      const file = path.join(dir, entry.name);
      if (entry.isDirectory()) await visit(file, depth + 1);
      else if (entry.isFile() && /\.gguf$/i.test(entry.name) && !/-0*(?:[2-9]|[1-9]\d+)-of-\d+\.gguf$/i.test(entry.name)) found.add(file);
    }
  }
  for (const dir of dirs) await visit(dir, 0);
  return [...found].sort();
}
export const PRESETS = {
  generation: { name: 'Быстрая генерация · RX 5700 XT', kv: 'q4_0', fa: 'on', batch: 2048, ub: 128, env: { GGML_VK_DISABLE_HOST_VISIBLE_VIDMEM: '1', GGML_VK_ENABLE_MEMORY_PRIORITY: '1', GGML_VK_SUBALLOCATION_BLOCK_SIZE: '4194304' } },
  prefill: { name: 'Быстрый prefill · RX 5700 XT', kv: 'q4_0', fa: 'on', batch: 2048, ub: 128, env: { GGML_VK_DISABLE_HOST_VISIBLE_VIDMEM: '1', GGML_VK_ENABLE_MEMORY_PRIORITY: '1' } },
  universal: { name: 'Универсальный · Vulkan / CUDA', kv: 'f16', fa: 'auto', batch: 512, ub: 128, env: {} },
  cpu: { name: 'CPU · без выгрузки на GPU', kv: 'f16', fa: 'off', batch: 512, ub: 128, env: {} },
  compatible: { name: 'Совместимый · FP16 KV', kv: 'f16', fa: 'auto', batch: 512, ub: 128, env: {} },
};
export function launchPlan(cfg, profile = cfg.profile, override = {}) {
  if (!Object.hasOwn(PRESETS, profile)) throw new Error('Неизвестный профиль');
  const preset = { ...PRESETS[profile], ...cfg.launch, ...override };
  if (preset.kvK) preset.kv = preset.kvK;
  const kvV = preset.kvV || preset.kv;
  const gpuLayers = profile === 'cpu' || cfg.backend === 'cpu' ? 0 : (preset.gpuLayers ?? 99);
  const parallel = preset.parallel ?? 1;
  for (const [key, value, minimum] of [['batch',preset.batch,1],['ub',preset.ub,1],['gpuLayers',gpuLayers,0],['parallel',parallel,1]]) if (!Number.isInteger(value) || value < minimum || value > 2147483647) throw new Error('Некорректный параметр: ' + key);
  if (preset.ub > preset.batch) throw new Error('Microbatch не должен превышать batch.');
  if (!['on','off','auto'].includes(preset.fa) || !['f32','f16','bf16','q8_0','q4_0','q4_1','q5_0','q5_1','iq4_nl'].includes(preset.kv) || !['f32','f16','bf16','q8_0','q4_0','q4_1','q5_0','q5_1','iq4_nl'].includes(kvV)) throw new Error('Неверные FA / KV.');
  const exact = preset.argsOverride;
  if (exact !== undefined && (!Array.isArray(exact) || exact.length > 512 || exact.some(v => typeof v !== 'string' || /[\r\n\0]/.test(v)))) throw new Error('Полный список аргументов должен быть массивом строк без переносов.');
  const extra = exact === undefined ? (preset.extraArgs || []) : [];
  if (!Array.isArray(extra) || extra.some(v => typeof v !== 'string' || /[\r\n\0]/.test(v))) throw new Error('Дополнительные аргументы: JSON-массив строк.');
  const managed = new Set(['-m','--model','-c','--ctx-size','-t','--threads','-ngl','--gpu-layers','-np','--parallel','-b','--batch-size','-ub','--ubatch-size','-fa','--flash-attn','-ctk','--cache-type-k','-ctv','--cache-type-v','--port','--host','--alias','--metrics','--slots','--no-slots']);
  if (extra.some(v => managed.has(v.split('=')[0]))) throw new Error('Основные параметры меняются в полях формы, без дублирования в аргументах.');
  if (!preset.kv) throw new Error('Неизвестный профиль');
  if (!cfg.server || (exact === undefined && !cfg.model)) throw new Error('Сначала выберите модель и llama-server.');
  if (!Number.isInteger(cfg.context) || cfg.context < 0 || !Number.isInteger(cfg.threads) || cfg.threads < 1 || !Number.isInteger(cfg.port) || cfg.port < 1 || cfg.port > 65535) throw new Error('Проверьте контекст (0 или положительное число), потоки и порт.');
  const env = { ...process.env };
  for (const key of Object.keys(env)) if (/^GGML_VK_(PERF_LOGGER.*|SYNC_LOGGER|MEMORY_LOGGER|PIPELINE_STATS|SUBALLOCATION_BLOCK_SIZE|DISABLE_HOST_VISIBLE_VIDMEM|ENABLE_MEMORY_PRIORITY|DISABLE_ASYNC|DISABLE_MMVQ)$/.test(key)) delete env[key];
  if (preset.env && (typeof preset.env !== 'object' || Array.isArray(preset.env) || Object.entries(preset.env).some(([k,v]) => !/^(?:GGML_|CUDA_|HIP_|ROCR_|HSA_|VK_)[A-Z0-9_]+$/.test(k) || typeof v !== 'string' || /[\r\n\0]/.test(v)))) throw new Error('Переменные окружения: объект строк GGML_ / CUDA_ / HIP_ / ROCR_ / HSA_ / VK_.');
  Object.assign(env, preset.env);
  const args = exact === undefined ? ['-m', cfg.model, '--alias', 'local-model', '-ngl', String(gpuLayers), '-c', String(cfg.context), '-t', String(cfg.threads), '-np', String(parallel), '-b', String(preset.batch), '-ub', String(preset.ub), '-fa', preset.fa, '-ctk', preset.kv, '-ctv', kvV, '--cache-ram', '0', '--metrics', '--slots', '--jinja', '--host', '127.0.0.1', '--port', String(cfg.port), ...extra] : [...exact];
  const readArgument = (names, fallback) => { let value=fallback;for(let i=0;i<args.length;i++)for(const name of names){if(args[i]===name&&i+1<args.length)value=args[i+1];else if(args[i].startsWith(name+'='))value=args[i].slice(name.length+1);}return value; };
  const port=Number(readArgument(['--port'],8080));
  if(!Number.isInteger(port)||port<1||port>65535)throw new Error('Неверный порт в списке аргументов.');
  const bindHost=readArgument(['--host'],'127.0.0.1');
  const targetHost=['0.0.0.0','::'].includes(bindHost)?'127.0.0.1':bindHost;
  const connectHost=targetHost.includes(':')&&!targetHost.startsWith('[')?'['+targetHost+']':targetHost;
  return { executable: cfg.server, args, env, profile, preset, port, connectHost };
}
export async function fingerprint(pid) {
  try {
    if (process.platform === 'win32') {
      const { stdout } = await exec('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(ROOT, 'process-info.ps1'), '-ProcessId', String(pid)], { windowsHide: true });
      return JSON.parse(stdout.replace(/^\uFEFF/, '').trim());
    }
    const [content, executable] = await Promise.all([readFile(`/proc/${pid}/stat`, 'utf8'), readlink(`/proc/${pid}/exe`)]);
    const fields = content.slice(content.lastIndexOf(')') + 2).trim().split(/\s+/);
    return { token: fields[19], executable, started_utc: null };
  } catch { return null; }
}
function identityMatches(state, fp) {
  if (!fp) return false;
  if (state.fingerprint) return state.fingerprint.token === fp.token && String(state.fingerprint.executable).toLowerCase() === String(fp.executable).toLowerCase();
  return state.started_utc && Date.parse(state.started_utc) === Date.parse(fp.started_utc) && /llama-server(?:\.exe)?$/i.test(fp.executable);
}
export async function ownedState(port = null) {
  for (const file of (process.env.LLAMA_LAUNCHERS ? [path.join(LAUNCHERS,'server-state.json')] : [path.join(LAUNCHERS, 'server-state.json'), path.resolve(ROOT, '../llama-diagnostics/server-state.json')])) {
    const state = await readJson(file);
    if (state?.process_id && (port === null || Number(state.port || 8080) === port) && identityMatches(state, await fingerprint(state.process_id))) return { ...state, stateFile: file };
  }
  return null;
}
export async function stopServer(port = null) {
  const state = await ownedState(port);
  if (!state) return false;
  // Fingerprint is checked again immediately before termination.
  if (!identityMatches(state, await fingerprint(state.process_id))) throw new Error('Процесс изменился; остановка отменена.');
  if (process.platform === 'win32') await exec('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(ROOT, 'process-info.ps1'), '-ProcessId', String(state.process_id), '-Stop', '-ExpectedToken', state.fingerprint?.token || (await fingerprint(state.process_id)).token], { windowsHide: true });
  else process.kill(state.process_id, 'SIGTERM');
  for (let i = 0; i < 80; i++) { if (!await fingerprint(state.process_id)) return true; await pause(125); }
  throw new Error('Сервер не завершился за 10 секунд.');
}
export async function serverRequest(cfg, route, body, timeout = 300000, signal) {
  const res = await fetch(`http://${cfg.connectHost||'127.0.0.1'}:${cfg.port}${route}`, { method: body ? 'POST' : 'GET', headers: body ? { 'Content-Type': 'application/json' } : {}, body: body ? JSON.stringify(body) : undefined, signal: signal?AbortSignal.any([signal,AbortSignal.timeout(timeout)]):AbortSignal.timeout(timeout) });
  if (!res.ok) throw new Error(`${route}: HTTP ${res.status} ${(await res.text()).slice(0, 400)}`);
  return res.json();
}
async function launchServer(cfg, profile = cfg.profile, override = {}, options = {}) {
  const plan = launchPlan(cfg, profile, override);
  if (!await exists(cfg.server) || (plan.preset.argsOverride===undefined && !await exists(cfg.model))) throw new Error('Не найден сервер или файл модели. Проверьте пути.');
  cfg={...cfg,port:plan.port,connectHost:plan.connectHost};
  await mkdir(path.join(LAUNCHERS, 'logs'), { recursive: true });
  const net = await import('node:net');
  const occupied = await new Promise(resolve => { const socket = net.createConnection({ host: (cfg.connectHost || '127.0.0.1').replace(/^\[|\]$/g,''), port: cfg.port }); socket.once('connect', () => { socket.destroy(); resolve(true); }); socket.once('error', () => resolve(false)); });
  if (occupied) {
    const owned = await ownedState(cfg.port);
    if (!owned) throw new Error(`Порт ${cfg.port} занят чужим процессом. Выберите другой порт.`);
    if(!options.force){
      let slots; try { slots = await serverRequest(cfg, '/slots', null, 3000); } catch { throw new Error('Не удалось проверить активные запросы. Сначала остановите сервер через меню.'); }
      if (slots.some(slot => slot.is_processing)) throw new Error('Есть активный запрос. Дождитесь его завершения перед перезапуском.');
    }
    await stopServer(cfg.port); await pause(250);
  }
  const log = path.join(LAUNCHERS, 'logs', new Date().toISOString().replace(/[:.]/g, '-') + '.log');
  const handle = await open(log, 'a');
  let child;
  try {
    child = spawn(plan.executable, plan.args, { cwd: APP_HOME, env: plan.env, detached: true, windowsHide: true, stdio: ['ignore', handle.fd, handle.fd] });
    await new Promise((resolve, reject) => { child.once('spawn', resolve); child.once('error', reject); });
  } finally { await handle.close(); }
  child.unref();
  let fp = await fingerprint(child.pid);
  if (!fp) { try { child.kill(); } catch {} throw new Error(`Не удалось проверить запуск процесса. Лог: ${log}`); }
  const state = { connectHost: cfg.connectHost, launchSettings: cfg, process_id: child.pid, fingerprint: fp, started_utc: fp?.started_utc, stderr: log, config: `${profile}-manager.json`, port: cfg.port, model: cfg.model, executable: cfg.server, arguments: plan.args };
  await saveJson(path.join(LAUNCHERS, 'server-state.json'), state);
  await saveJson(path.join(LAUNCHERS, `${profile}-manager.json`), { executable: plan.executable, arguments: plan.args, environment: plan.preset.env, clear_environment: ['GGML_VK_SUBALLOCATION_BLOCK_SIZE', 'GGML_VK_DISABLE_HOST_VISIBLE_VIDMEM', 'GGML_VK_ENABLE_MEMORY_PRIORITY', 'GGML_VK_PERF_LOGGER'] });
  let exit = null; child.once('exit', code => { exit = code ?? -1; });
  const deadline = Date.now() + 180000;
  while (Date.now() < deadline) {
    options.signal?.throwIfAborted();
    if (exit !== null || !await fingerprint(child.pid)) throw new Error(`Сервер завершился. Лог: ${log}`);
    try { await serverRequest(cfg, '/health', null, 1500); return state; } catch {}
    await pause(750);
  }
  await stopServer(cfg.port); throw new Error(`Истекло время загрузки. Лог: ${log}`);
}
export async function startServer(cfg, profile = cfg.profile, override = {}, options = {}) {
  const effective=launchPlan(cfg,profile,override);
  cfg={...cfg,port:effective.port,connectHost:effective.connectHost};
  if(!await exists(cfg.server)||(effective.preset.argsOverride===undefined&&!await exists(cfg.model)))throw new Error('Не найден сервер или файл модели. Проверьте пути.');
  const previous = await ownedState();
  const oldConfig = previous ? await readJson(path.join(path.dirname(previous.stateFile), previous.config || '')) : null;
  try {
    if(previous && previous.port!==cfg.port){
      if(!options.force){const slots=await serverRequest({...cfg,port:previous.port},'/slots',null,3000);if(slots.some(s=>s.is_processing))throw new Error('Есть активный запрос на прежнем порту.');}
      await stopServer(previous.port);
    }
    return await launchServer(cfg, profile, override, options);
  }
  catch (error) {
    if (previous && !identityMatches(previous, await fingerprint(previous.process_id)) && oldConfig?.arguments) {
      try {
        const args = oldConfig.arguments.map(value => String(value).replace(/^"(.*)"$/, '$1'));
        const val = (key, fallback) => args.includes(key) ? args[args.indexOf(key) + 1] : fallback;
        const oldProfile = previous.config.includes('prefill') ? 'prefill' : previous.config.includes('compatible') ? 'compatible' : 'generation';
        const recovered = { ...(previous.launchSettings || cfg), server: oldConfig.executable, model: val('-m', cfg.model), context: Number(val('-c', 4096)), threads: Number(val('-t', cfg.threads)), port: Number(val('--port', cfg.port)) };
        await saveJson(path.join(DATA, 'last-good-launch.json'), oldConfig);
        await launchServer(recovered, oldProfile, { env: oldConfig.environment || PRESETS[oldProfile].env, kv: val('-ctk', 'q4_0'), fa: val('-fa', 'on'), ub: Number(val('-ub', 128)), batch: Number(val('-b', 2048)) });
        error.message += ' Предыдущий режим восстановлен.';
      } catch (recovery) { error.message += ` Восстановление не удалось: ${recovery.message}`; }
    }
    throw error;
  }
}
export function hfUrl(repo, filename, revision = 'main') {
  if (!/^[\w.-]+\/[\w.-]+$/.test(repo) || !filename || filename.split('/').some(part => part === '..')) throw new Error('Некорректный репозиторий или имя файла');
  return `https://huggingface.co/${repo}/resolve/${encodeURIComponent(revision)}/${filename.split('/').map(encodeURIComponent).join('/')}`;
}
export async function hfFiles(repo) {
  if (!/^[\w.-]+\/[\w.-]+$/.test(repo)) throw new Error('Репозиторий вводится как owner/name.');
  const res = await fetch(`https://huggingface.co/api/models/${repo}?blobs=true`, { headers: process.env.HF_TOKEN ? { Authorization: `Bearer ${process.env.HF_TOKEN}` } : {} });
  if (!res.ok) throw new Error(`Hugging Face: HTTP ${res.status}. Для закрытых репозиториев задайте HF_TOKEN.`);
  const model = await res.json();
  return (model.siblings || []).filter(file => /\.gguf$/i.test(file.rfilename)).map(file => ({ name: file.rfilename, size: file.size || file.lfs?.size || null, sha256: file.lfs?.sha256 || null, repo, revision: model.sha || 'main' }));
}
export async function bonsaiCatalog(refresh = false) {
  const file = path.join(DATA, 'bonsai-catalog.json');
  const cache = await readJson(file) || await readJson(path.join(ROOT, 'bonsai-catalog.json'));
  if (!refresh && cache?.format === 'gguf' && cache?.models?.length) return cache;
  const found = new Map();
  for (const query of ['Bonsai', 'Bonsai-Uncensored']) {
    let url = `https://huggingface.co/api/models?search=${query}&limit=100&full=true&sort=downloads&direction=-1`;
    const seen = new Set();
    while (url && !seen.has(url)) {
      seen.add(url);
      const response = await fetch(url, { headers: process.env.HF_TOKEN ? { Authorization: `Bearer ${process.env.HF_TOKEN}` } : {} });
      if (!response.ok) throw new Error(`Каталог Hugging Face: HTTP ${response.status}`);
      for (const model of await response.json()) {
        const files = (model.siblings || []).filter(file => /\.gguf$/i.test(file.rfilename));
        if (/bonsai/i.test(model.id) && files.length) found.set(model.id, { id: model.id, downloads: model.downloads || 0, uncensored: /uncensored/i.test(model.id), official: model.id.startsWith('prism-ml/'), gated: Boolean(model.gated), files: files.map(file => file.rfilename) });
      }
      const next = response.headers.get('link')?.match(/<([^>]+)>;\s*rel="next"/);
      url = next?.[1] || null;
      if (url && new URL(url).hostname !== 'huggingface.co') throw new Error('Некорректная ссылка каталога');
    }
  }
  const result = { format: 'gguf', updatedAt: new Date().toISOString(), source: 'https://huggingface.co/models?search=Bonsai', models: [...found.values()].sort((a, b) => Number(b.official) - Number(a.official) || b.downloads - a.downloads) };
  await saveJson(file, result); return result;
}
export async function sha256(file) { const hash = createHash('sha256'); for await (const chunk of createReadStream(file)) hash.update(chunk); return hash.digest('hex'); }
async function validateDownload(file, destination, options) {
  if (options.sha256 && (await sha256(file)).toLowerCase() !== options.sha256.toLowerCase()) throw new Error('SHA-256 не совпал. Файл не добавлен в готовые модели.');
  if (/\.gguf$/i.test(destination)) {
    const handle = await open(file, 'r'); const header = Buffer.alloc(4);
    try { await handle.read(header, 0, 4, 0); } finally { await handle.close(); }
    if (header.toString('ascii') !== 'GGUF') throw new Error('Ответ не является GGUF. Файл не добавлен в готовые модели.');
  }
}
export async function download(url,destination,options={}){
  const stop=new AbortController();let lastData=Date.now();const timer=setInterval(()=>{if(Date.now()-lastData>120000)stop.abort(Error('Сервер загрузки не передаёт данные более двух минут. Частичный файл сохранён.'));},10000);timer.unref();
  try{return await downloadFile(url,destination,{...options,signal:options.signal?AbortSignal.any([options.signal,stop.signal]):stop.signal,onProgress:(...args)=>{lastData=Date.now();options.onProgress?.(...args);}});}finally{clearInterval(timer);}
}
async function downloadFile(url, destination, options = {}) {
  const parsed = new URL(url);
  if (!['https:', 'http:'].includes(parsed.protocol)) throw new Error('Поддерживаются только HTTP/HTTPS ссылки.');
  await mkdir(path.dirname(destination), { recursive: true });
  if (await exists(destination)) {
    const info = await stat(destination);
    if (options.size && info.size !== options.size) throw new Error('Файл с таким именем уже существует, но размер отличается. Он не перезаписан.');
    options.onProgress?.(info.size,info.size,{connections:0,stage:'verify'});await validateDownload(destination, destination, options);options.onProgress?.(info.size,info.size,{connections:0,stage:'done'});
    return { existing: true, size: info.size };
  }
  const partial = destination + '.part', metaPath = partial + '.json';
  const meta = await readJson(metaPath);
  let offset = await exists(partial) ? (await stat(partial)).size : 0;
  if (offset && meta?.url !== url) throw new Error('Частичный файл относится к другой ссылке. Выберите другое имя или удалите только этот .part.');
  if(options.size){const space=await statfs(path.dirname(destination)).catch(()=>null);if(space&&options.size-offset>Number(space.bavail)*Number(space.bsize))throw Error('Недостаточно места для оставшейся части загрузки. Частичный файл сохранён.');}
  const connections=Math.max(1,Math.min(16,Math.floor(Number(options.connections||process.env.LLAMA_DOWNLOAD_CONNECTIONS||8))||1));
  const parallel=connections>1&&options.size>=64*1024*1024;
  const headers = {};
  if (parsed.hostname === 'huggingface.co' && process.env.HF_TOKEN) headers.Authorization = `Bearer ${process.env.HF_TOKEN}`;
  if (offset) { headers.Range = `bytes=${offset}-`; if (meta.etag) headers['If-Range'] = meta.etag; }
  if(parallel)headers.Range=`bytes=${offset}-${offset}`;
  const response = await fetch(url, { headers, signal: options.signal });
  if (!response.ok) {
    const fullSize = response.headers.get('content-range')?.match(/^bytes \*\/(\d+)$/)?.[1];
    if (response.status === 416 && fullSize && offset === Number(fullSize) && (!options.size || offset === options.size)) {
      await validateDownload(partial, destination, options);
      await rename(partial, destination);await unlink(metaPath).catch(()=>{});options.onProgress?.(offset,offset,{connections:0,stage:'done'}); return { existing: false, size: offset };
    }
    throw new Error(`Загрузка: HTTP ${response.status}. Частичный файл сохранен.`);
  }
  if (offset && response.status === 206) {
    const range = response.headers.get('content-range')?.match(/^bytes (\d+)-(\d+)\/(\d+)$/);
    if (!range || Number(range[1]) !== offset) throw new Error('Сервер прислал неверный диапазон докачки.');
  } else offset = 0;
  const rangeTotal = response.headers.get('content-range')?.match(/\/(\d+)$/)?.[1];
  const length = response.headers.get('content-length');
  const total = options.size || (rangeTotal ? Number(rangeTotal) : length !== null ? Number(length) + offset : null);
  if(!parallel&&connections>1&&total>=64*1024*1024&&response.headers.get('accept-ranges')==='bytes'){await response.body.cancel();return download(url,destination,{...options,size:total});}
  await saveJson(metaPath, { url, etag: response.headers.get('etag'), size: total });
  let received = offset, last = 0;
  if(parallel&&response.status===206&&!options.sha256&&!response.headers.get('etag')){await response.body.cancel();return download(url,destination,{...options,connections:1});}
  if(parallel&&response.status===206&&(options.sha256||response.headers.get('etag'))){
    const etag=response.headers.get('etag');await response.body.cancel();
    try{received=await parallelDownload(url,partial,{offset,total,headers,etag,signal:options.signal,onProgress:options.onProgress,connections,getConnections:options.getConnections,resolvedURL:response.url,curl:process.env.LLAMA_DOWNLOAD_TRANSPORT==='node'?null:await which(process.platform==='win32'?'curl.exe':'curl')});}
    catch(error){if(error.code==='RANGE_UNSUPPORTED')return download(url,destination,{...options,connections:1});throw error;}
    options.onProgress?.(received,total,{connections,stage:'verify'});
    await validateDownload(partial,destination,options);await rename(partial,destination);await unlink(metaPath).catch(()=>{});options.onProgress?.(received,total,{connections,stage:'done'});return {existing:false,size:received};
  }
  options.onProgress?.(offset,total,{connections:1});
  async function* progress() {
    for await (const chunk of Readable.fromWeb(response.body)) {
      received += chunk.length;
      if (Date.now() - last > 350) { last = Date.now(); options.onProgress?.(received, total); }
      yield chunk;
    }
  }
  await pipeline(progress(), createWriteStream(partial, { flags: offset ? 'a' : 'w' }));
  if (total && received !== total) throw new Error(`Размер не совпал: ${received} / ${total}. Файл оставлен как .part.`);
  options.onProgress?.(received,total,{connections:1,stage:'verify'});
  await validateDownload(partial, destination, options);
  await rename(partial, destination);await unlink(metaPath).catch(()=>{}); options.onProgress?.(received, total,{connections:1,stage:'done'});
  return { existing: false, size: received };
}
export async function run(command, args, options = {}) {
  const name = path.basename(command);
  const label = /cmake/i.test(name) ? (args.includes('--build') ? 'Сборка llama.cpp' : 'Подготовка сборки')
    : /^git/i.test(name) ? 'Получение исходников'
    : /powershell/i.test(name) && args.some(arg => String(arg).endsWith('extract.ps1')) ? 'Распаковка архива'
    : /opencode/i.test(name) ? (args.includes('--version') ? 'Проверка OpenCode' : 'Запуск OpenCode')
    : /llama-server/i.test(name) ? 'Проверка llama.cpp' : name;
  console.log(`\n  ${label}…\n`);
  const child = spawn(command, args, { cwd:APP_HOME, stdio: 'inherit', windowsHide: false, ...options });
  await new Promise((resolve, reject) => { child.once('error', reject); child.once('exit', code => code === 0 ? resolve() : reject(new Error(`${path.basename(command)}: код ${code}`))); });
}
