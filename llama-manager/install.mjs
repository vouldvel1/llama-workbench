import {buildLlama} from './build.mjs';
import {detectLinux,dependencyPlan,checkDependencies} from './linux.mjs';
export async function resolveLlamaRelease(source,backend='vulkan',platform=process.platform,arch=process.arch){
  const repo=source==='prism'?'PrismML-Eng/llama.cpp':'ggml-org/llama.cpp';
  const response = await fetch(`https://api.github.com/repos/${repo}/releases/latest`, { headers: { 'User-Agent': 'llama-local-manager' },signal:AbortSignal.timeout(30000) });
  if (!response.ok) throw new Error(`GitHub Releases: HTTP ${response.status}`);
  let release = await response.json();
  const pattern = releasePattern(source, platform, arch, backend);
  let asset = release.assets.find(item => pattern.test(item.name));
  if (!asset) {
    const list = await fetch(`https://api.github.com/repos/${repo}/releases?per_page=20`, {headers:{'User-Agent':'llama-local-manager'},signal:AbortSignal.timeout(30000)});
    if (!list.ok) throw new Error('Не удалось получить список выпусков.');
    release = (await list.json()).find(r => !r.draft && r.assets.some(a => pattern.test(a.name)));
    asset = release?.assets.find(a => pattern.test(a.name));
  }
  if (!asset) throw new Error('Готовой сборки выбранного backend для этой платформы нет. На Linux выберите сборку из исходников.');
  return {release,asset};
}
import path from 'node:path';
import { readdir, mkdir, chmod, writeFile } from 'node:fs/promises';
import { ROOT, DATA, download, run, which, exists, saveJson } from './lib.mjs';
import { progressBar } from './ui.mjs';
import {execFile} from 'node:child_process';
import {promisify} from 'node:util';
const execHip=promisify(execFile);
export async function hipBuildEnvironment({find=which,execute=execHip,environment=process.env}={}){
  const command=await find('hipconfig')||'/opt/rocm/bin/hipconfig';
  try{
    const root=(await execute(command,['-R'],{timeout:10000})).stdout.trim();
    const compiler=(await execute(command,['-l'],{timeout:10000})).stdout.trim();
    if(!path.isAbsolute(root)||!path.isAbsolute(compiler))throw Error('Неверные пути SDK');
    return {...environment,HIP_PATH:root,HIPCXX:path.join(compiler,'clang'),PATH:path.join(root,'bin')+path.delimiter+(environment.PATH||'')};
  }catch{throw Error('Не найден ROCm SDK с hipconfig. Установите зависимости ROCm/HIP и повторите сборку.');}
}

export function archDependencies(backend = 'vulkan', vendor = 'amd') { if(backend==='hip')return ['-S','--needed','base-devel','cmake','ninja','git','hip-runtime-amd','hipblas','rocblas','rocm-llvm']; if (backend === 'cuda') return ['-S','--needed','base-devel','cmake','ninja','git','cuda']; if (backend === 'cpu') return ['-S','--needed','base-devel','cmake','ninja','git']; const deps = ['-S', '--needed', 'base-devel', 'cmake', 'ninja', 'git', 'vulkan-headers', 'vulkan-icd-loader', 'vulkan-radeon', 'shaderc', 'spirv-headers', 'vulkan-tools']; return vendor === 'intel' ? deps.map(x => x === 'vulkan-radeon' ? 'vulkan-intel' : x) : vendor === 'nvidia' ? deps.filter(x => x !== 'vulkan-radeon') : deps; }
export function releasePattern(source, platform, arch, backend = 'vulkan') {
  if (!['prism', 'upstream'].includes(source) || !['x64', 'arm64'].includes(arch)) throw new Error('Платформа не поддерживается');
  if (!['cpu','cuda','vulkan','hip'].includes(backend)) throw Error('Неизвестный backend.');
  if (backend === 'hip') return new RegExp('^llama-.*-bin-' + (platform === 'win32' ? 'win' : 'ubuntu') + '-(?:rocm|hip)-[0-9.]+-' + arch + (platform === 'win32' ? '\\.zip$' : '\\.tar\\.gz$'));
  if (backend === 'cuda') return new RegExp('^llama-.*-bin-' + (platform === 'win32' ? 'win' : 'ubuntu') + '-cuda-[0-9.]+-' + arch + (platform === 'win32' ? '\\.zip$' : '\\.tar\\.gz$'));
  if (backend === 'cpu') return new RegExp('^llama-.*-bin-' + (platform === 'win32' ? 'win' : 'ubuntu') + '-(?:cpu-|avx2-)?' + arch + (platform === 'win32' ? '\\.zip$' : '\\.tar\\.gz$'));
  if (platform === 'win32') return new RegExp(`-bin-win-vulkan-${arch}\\.zip$`);
  return new RegExp(`-bin-ubuntu-vulkan-${arch}\\.tar\\.gz$`);
}
async function findExecutable(dir, name, depth = 0) {
  if (depth > 6) return null;
  const entries = await readdir(dir, { withFileTypes: true });
  for (const entry of entries) if (entry.isFile() && entry.name === name) return path.join(dir, entry.name);
  for (const entry of entries) if (entry.isDirectory()) { const hit = await findExecutable(path.join(dir, entry.name), name, depth + 1); if (hit) return hit; }
  return null;
}
async function extract(archive, directory) {
  await mkdir(directory, { recursive: true });
  if (process.platform === 'win32') await run('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(ROOT, 'extract.ps1'), '-Archive', archive, '-Destination', directory]);
  else await run('tar', ['-xzf', archive, '-C', directory]);
}
export async function installLlama(cfg, source = 'prism', build = process.platform !== 'win32') {
  const backend = cfg.backend || 'vulkan';
  cfg.onStage?.('prepare','Подготовка установки');
  const repo = source === 'prism' ? 'PrismML-Eng/llama.cpp' : 'ggml-org/llama.cpp';
  if (build) {
    if (process.platform === 'linux') {
      const deps=dependencyPlan(await detectLinux(),backend,cfg.gpuVendor||'amd');
      if(cfg.nonInteractive){
        const check=await checkDependencies(deps);if(check.needsDependencies){await mkdir(cfg.installDir,{recursive:true});const script=path.join(cfg.installDir,'Install-Dependencies-'+backend+'.sh');await writeFile(script,deps.script);await chmod(script,0o755);throw Error('Нужны зависимости: '+check.missing.join(', ')+'. Запустите bash '+script+' в терминале и повторите установку.');}
      }else {
        if(deps.system.atomic)throw Error(deps.notes.join(' '));
        for(const [command,...args]of deps.commands)await run('sudo',[command,...args]);
        const check=await checkDependencies(deps);if(check.needsDependencies)throw Error('Не найдены зависимости: '+check.missing.join(', ')+'. '+deps.notes.join(' '));
      }
    }
    return buildLlama(cfg,source,hipBuildEnvironment);
  }
  const {release,asset}=cfg.installPlan?.release&&cfg.installPlan?.asset?cfg.installPlan:await resolveLlamaRelease(source,backend);
  const version = String(release.tag_name).replace(/[^\w.-]/g, '_');
  const directory = path.join(cfg.installDir, source + '-' + backend + '-' + version + '-' + Date.now());
  const archive = path.join(cfg.installDir, 'downloads', asset.name);
  cfg.onStage?.('download','Скачивание '+asset.name);
  await download(asset.browser_download_url, archive, { size: asset.size, sha256: asset.digest?.startsWith('sha256:') ? asset.digest.slice(7) : null, onProgress: cfg.onProgress || progressBar() });
  console.log(); cfg.onStage?.('extract','Распаковка сборки'); await extract(archive, directory);
  if (backend === 'cuda' && process.platform === 'win32') {
    const cudaVersion = asset.name.match(/cuda-([0-9.]+)-/)[1];
    const runtime = release.assets.find(a => a.name.startsWith('cudart-') && a.name.endsWith(`-win-cuda-${cudaVersion}-${process.arch}.zip`));
    if (runtime) { const runtimeFile = path.join(cfg.installDir,'downloads',runtime.name); await download(runtime.browser_download_url,runtimeFile,{size:runtime.size,sha256:runtime.digest?.startsWith('sha256:')?runtime.digest.slice(7):null,onProgress:cfg.onProgress || progressBar()}); await extract(runtimeFile,directory); }
  }
  const server = await findExecutable(directory, process.platform === 'win32' ? 'llama-server.exe' : 'llama-server');
  if (!server) throw new Error('В архиве не найден llama-server.');
  if (process.platform !== 'win32') await chmod(server, 0o755);
  cfg.onStage?.('verify','Проверка запуска программы');
  try { await run(server, ['--version']); }
  catch (error) {
    if (backend==='hip') throw Error('Сборка ROCm/HIP не запускается. Проверьте совместимость GPU и установленный AMD HIP/ROCm Runtime нужной версии. '+error.message);
    if (process.platform !== 'win32' || !await which('winget.exe')) throw error;
    console.log('Проверка запуска не прошла. Устанавливается Visual C++ Runtime.');
    await run('winget.exe', ['install', '--source', 'winget', '--id', 'Microsoft.VCRedist.2015+.x64', '--exact', '--accept-package-agreements', '--accept-source-agreements']);
    await run(server, ['--version']);
  }
  await saveJson(path.join(directory, 'installation.json'), { source: release.html_url, asset: asset.name, digest: asset.digest || null, installedAt: new Date().toISOString() });
  cfg.server = server; cfg.source = source; return server;
}
export async function installOpenCode(cfg) {
  const platform = process.platform === 'win32' ? 'windows' : process.platform === 'linux' ? 'linux' : null;
  if (!platform || !['x64', 'arm64'].includes(process.arch)) throw new Error('Поддерживаются Windows и Linux x64/arm64.');
  const name = `opencode-${platform}-${process.arch}.${platform === 'windows' ? 'zip' : 'tar.gz'}`;
  const directory = path.join(cfg.installDir, 'opencode-' + Date.now());
  const archive = path.join(directory, name);
  const url = `https://opencode.ai/update/api/latest/cli/opencode/${name}`;
  cfg.onStage?.('download','Скачивание OpenCode CLI');
  await download(url, archive, { onProgress: cfg.onProgress || progressBar() }); console.log();
  const extracted = path.join(directory, 'bin'); cfg.onStage?.('extract','Распаковка OpenCode'); await extract(archive, extracted);
  const executable = await findExecutable(extracted, platform === 'windows' ? 'opencode.exe' : 'opencode');
  if (!executable) throw new Error('OpenCode не найден в архиве.');
  if (process.platform !== 'win32') await chmod(executable, 0o755);
  cfg.onStage?.('verify','Проверка OpenCode');
  await run(executable, ['--version']); cfg.opencode = executable;
  await saveJson(path.join(directory, 'installation.json'), { source: url, installedAt: new Date().toISOString() });
  return executable;
}
export async function openCodeConfig(cfg) {
  const file = path.join(DATA, 'opencode-local.json');
  const limit = cfg.context > 0 ? { context: cfg.context } : undefined;
  await saveJson(file, { $schema: 'https://opencode.ai/config.json', model: 'local/local-model', providers: { local: { name: 'Local llama.cpp', package: '@opencode/ai/providers/openai-compatible', settings: { baseURL: `http://127.0.0.1:${cfg.port}/v1`, apiKey: 'local', headerTimeout: 600000, encoding: 'none' }, models: { 'local-model': { name: path.basename(cfg.model), modelID: 'local-model', limit } } } } });
  return file;
}
