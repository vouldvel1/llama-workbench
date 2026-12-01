import {buildOptions,windowsDependencies} from '../llama-manager/build.mjs';
import path from 'node:path';
import os from 'node:os';
import {stat} from 'node:fs/promises';
import {execFile} from 'node:child_process';
import {promisify} from 'node:util';
import {randomUUID,createHash} from 'node:crypto';
import {DATA,APP_HOME,cleanPath,portableValue,readJson,saveJson,settings,which} from '../llama-manager/lib.mjs';
import {detectLinux,dependencyPlan,checkDependencies} from '../llama-manager/linux.mjs';
import {resolveLlamaRelease} from '../llama-manager/install.mjs';
const exec=promisify(execFile);
const inventoryFile=path.join(DATA,'installations.json');
const versionCache=new Map();
export async function inspectTool(file){
 if(!file)return {status:'missing',file:'',version:null};
 let info;try{info=await stat(file);if(!info.isFile())throw Error();}catch{return {status:'missing',file,version:null};}
 const key=file+':'+info.mtimeMs;if(versionCache.has(key))return versionCache.get(key);
 let result;try{const {stdout,stderr}=await exec(file,['--version'],{windowsHide:true,timeout:15000,maxBuffer:65536});const text=(stdout+'\n'+stderr).replace(/\x1b\[[0-9;]*m/g,'').trim();result={status:'ready',file,version:text.split(/\r?\n/).filter(Boolean).slice(0,3).join(' · ').slice(0,240)};}catch(e){result={status:'broken',file,version:null,error:String(e.message).slice(0,500)};}
 versionCache.set(key,result);return result;
}
export function recommendedInstall(hardware,cfg){
 const vendor=hardware.gpus.some(g=>/NVIDIA/i.test(g.name))?'nvidia':hardware.gpus.some(g=>/Radeon|AMD/i.test(g.name))?'amd':hardware.gpus.some(g=>/Intel/i.test(g.name))?'intel':'unknown';
 return {backend:vendor==='nvidia'?'cuda':vendor==='amd'||vendor==='intel'?'vulkan':'cpu',gpuVendor:vendor==='unknown'?'amd':vendor,source:/bonsai|PQ2_0|PTQ1_0/i.test(cfg.model||'')?'prism':'upstream'};
}
export class Setup {
 constructor(hardware){this.hardware=hardware;this.plans=new Map();this.cached=null;}
 async status(refresh=false){
  const cfg=await settings();
  const signature=[cfg.server,cfg.opencode,cfg.model,cfg.installDir].join('|');
  if(!refresh&&this.cached?.signature===signature&&Date.now()-this.cached.at<15000)return this.cached.value;
  const hardware=await this.hardware(),llama=await inspectTool(cfg.server),opencode=await inspectTool(cfg.opencode||await which('opencode'));
  let model=false;try{model=(await stat(cfg.model)).isFile();}catch{}
  const dependencies=[];if(process.platform==='linux')for(const name of ['git','cmake','ninja','glslc','nvcc'])dependencies.push({name,found:Boolean(await which(name))});
  const system=process.platform==='linux'?await detectLinux():{name:'Windows',family:'windows'};
  const value={system,home:APP_HOME,hardware,recommendation:recommendedInstall(hardware,cfg),tools:{llama,opencode},model:{ready:model,name:cfg.model?path.basename(cfg.model):null},installDir:cfg.installDir,installations:portableValue(await readJson(inventoryFile))||[],dependencies,platform:process.platform};
  this.cached={signature,at:Date.now(),value};return value;
 }
 async prepare(body){
  const cfg=await settings(),status=await this.status();const target=body.target||'llama';if(!['llama','opencode'].includes(target))throw Error('Выберите программу.');
  const backend=body.backend==='auto'||!body.backend?status.recommendation.backend:body.backend;
  const source=body.source==='auto'||!body.source?status.recommendation.source:body.source;
  const gpuVendor=body.gpuVendor||status.recommendation.gpuVendor;
  if(!['vulkan','cuda','hip','cpu'].includes(backend)||!['prism','upstream','custom'].includes(source)||!['amd','intel','nvidia'].includes(gpuVendor))throw Error('Неизвестный вариант установки.');
  const installDir=body.installDir?cleanPath(body.installDir):cfg.installDir;
  const plan={id:randomUUID(),target,backend,source,gpuVendor,installDir,createdAt:Date.now(),files:[],steps:['Подготовка','Скачивание','Распаковка','Проверка'],needsDependencies:false};
  plan.method=target==='llama'&&(body.method==='source'||source==='custom'||process.platform!=='win32')?'source':'prebuilt';
  if(target==='llama'&&plan.method==='source'){
   plan.build=buildOptions(body);if(source==='custom'&&!plan.build.repository)throw Error('Укажите HTTPS-ссылку на свой репозиторий.');
   const dependencies=process.platform==='win32'?await windowsDependencies(backend):dependencyPlan(status.system,backend,gpuVendor);
   const check=process.platform==='win32'?dependencies:await checkDependencies(dependencies);Object.assign(plan,{needsDependencies:check.needsDependencies,missing:check.missing,dependencies,notes:dependencies.notes,dependencyScript:dependencies.script,system:status.system});
   plan.steps=['Зависимости','Получение исходников','Сборка','Проверка'];plan.version=plan.build.ref||'Последний commit выбранной ветки';
  }else if(target==='llama'&&process.platform==='win32'){
   const {release,asset}=await resolveLlamaRelease(source,backend);Object.assign(plan,{release,asset,version:release.tag_name});plan.files.push({name:asset.name,size:asset.size});
   if(backend==='cuda'){const version=asset.name.match(/cuda-([0-9.]+)-/)[1];const runtime=release.assets.find(a=>a.name.startsWith('cudart-')&&a.name.endsWith(`-win-cuda-${version}-${process.arch}.zip`));if(runtime)plan.files.push({name:runtime.name,size:runtime.size});}
  }else if(target==='llama'){
   if(process.platform!=='linux')throw Error('Поддерживаются Windows и Linux.');
   const dependencies=dependencyPlan(status.system,backend,gpuVendor),check=await checkDependencies(dependencies);Object.assign(plan,check);plan.dependencyScript=dependencies.script;plan.system=status.system;plan.notes=dependencies.notes;
   plan.steps=['Подготовка','Получение исходников','Сборка','Проверка'];plan.version='Из исходников';
  }else{
   const platform=process.platform==='win32'?'windows':process.platform==='linux'?'linux':null;if(!platform)throw Error('Поддерживаются Windows и Linux.');
   plan.files=[{name:`opencode-${platform}-${process.arch}.${platform==='windows'?'zip':'tar.gz'}`,size:null}];plan.version='Последний официальный выпуск';
  }
  if(target==='llama'&&backend==='hip')plan.notes=[...(plan.notes||[]),'ROCm/HIP: нужна совместимая AMD GPU и Runtime/SDK версии выбранной сборки. RX 5700 XT официально не поддерживается; для неё оставьте Vulkan. Bonsai PQ/PTQ поддерживается не каждой сборкой.'];
  this.plans.set(plan.id,plan);if(this.plans.size>20)this.plans.delete(this.plans.keys().next().value);
  return this.publicPlan(plan);
 }
 publicPlan(p){return {system:p.system,notes:p.notes,method:p.method,build:p.build,dependencies:p.dependencies,dependencyPackages:p.dependencies?.packages,home:APP_HOME,id:p.id,target:p.target,backend:p.backend,source:p.source,gpuVendor:p.gpuVendor,installDir:p.installDir,version:p.version,files:p.files,steps:p.steps,needsDependencies:p.needsDependencies,missing:p.missing,dependencyScript:p.dependencyScript,totalBytes:p.files.every(f=>f.size)?p.files.reduce((s,f)=>s+f.size,0):null};}
 plan(id){const p=this.plans.get(id);if(!p||Date.now()-p.createdAt>3600000)throw Error('План установки устарел. Нажмите «Проверить и продолжить».');return p;}
 async register(record){const list=portableValue(await readJson(inventoryFile))||[];const probe=await inspectTool(record.executable);if(probe.status!=='ready')throw Error('Установка не прошла проверку запуска: '+(probe.error||'файл не найден'));const item={...record,id:createHash('sha256').update(record.executable).digest('hex').slice(0,24),version:probe.version,installedAt:Date.now()};const old=list.findIndex(i=>i.executable===item.executable);if(old>=0)list[old]=item;else list.unshift(item);await saveJson(inventoryFile,portableValue(list,true));this.cached=null;return item;}
 async imported(body){if(!['llama','opencode'].includes(body.target))throw Error('Выберите программу.');return this.register({target:body.target,executable:cleanPath(body.file),backend:body.backend||'auto',source:'existing'});}
 async draft(id){const item=(portableValue(await readJson(inventoryFile))||[]).find(i=>i.id===id);if(!item)throw Error('Установка не найдена.');const cfg=await settings();if(item.target==='opencode')return {item,cfg,client:true};const next={...cfg,server:item.executable,selectedProfileId:null};const currentBackend=cfg.backend==='auto'?recommendedInstall(await this.hardware(),cfg).backend:cfg.backend;if(item.backend&&item.backend!=='auto')next.backend=item.backend;if(item.backend&&item.backend!=='auto'&&item.backend!==currentBackend){next.profile=item.backend==='cpu'?'cpu':'universal';next.launch={...cfg.launch,env:{}};delete next.launch.argsOverride;delete next.launch.argRows;}return {item,cfg:next,client:false};}
}
