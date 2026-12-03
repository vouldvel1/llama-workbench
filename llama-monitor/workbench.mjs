import {synchronizeLaunch} from '../llama-manager/launch-config.mjs';
import {installDependencies} from '../llama-manager/dependencies.mjs';
import {progressMeter} from '../llama-manager/download-progress.mjs';
import {checkUpdate,startUpdate,updateState,isUpdating} from '../llama-manager/update.mjs';
import {serverActivity,requireIdle} from './activity.mjs';
import {Profiles,launchSignature} from './profiles.mjs';
import {Setup} from './setup.mjs';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
import os from 'node:os';
import {readFile, writeFile, mkdir, open, stat, copyFile} from 'node:fs/promises';
import {execFile, spawn} from 'node:child_process';
import {promisify} from 'node:util';
import {DATA, APP_HOME, portableValue, cleanPath, LAUNCHERS, PRESETS, settings, saveSettings, models, modelContext, readJson, saveJson, launchPlan, startServer, stopServer, ownedState, hfFiles, hfUrl, download, bonsaiCatalog} from '../llama-manager/lib.mjs';
import { tune } from '../llama-manager/autotune.mjs';
const exec = promisify(execFile);
const serverJobs=new Set(['start','restart','stop','autotune']);

export function validateConfig(input, base) {
  input=portableValue(input);
  const keys=['server','model','context','threads','port','backend','profile','launch','modelDirs','downloadDir'];
  const cfg={...base}; for(const key of keys) if(Object.hasOwn(input,key)) cfg[key]=input[key];
  if(!['vulkan','cuda','hip','cpu','auto'].includes(cfg.backend||'auto'))throw Error('Выберите backend.');
  if(!Array.isArray(cfg.modelDirs)||cfg.modelDirs.some(v=>typeof v!=='string'))throw Error('Папки моделей: массив путей.');
  if(typeof cfg.server!=='string'||typeof cfg.model!=='string'||(cfg.launch?.argsOverride===undefined&&!cfg.model.toLowerCase().endsWith('.gguf')))throw Error('Нужны пути к llama-server и GGUF.');
  if(cfg.profile==='generation'||cfg.profile==='prefill'){
    if(cfg.backend==='cuda'||cfg.backend==='hip'||cfg.backend==='cpu')throw Error('Профиль RX 5700 XT рассчитан на Vulkan. Выберите универсальный или CPU.');
  }
  const synced=synchronizeLaunch(cfg),plan=launchPlan(synced);synced.port=plan.port;synced.connectHost=plan.connectHost;return synced;
}
export function clientConfig(input) {
  const {client='opencode2', model='local-model', context=16384, output=4096, apiKey='local'}=input;
  const url=new URL(input.baseURL||'http://127.0.0.1:8080/v1');
  if(!['http:','https:'].includes(url.protocol)||url.username||url.password||url.search||url.hash)throw Error('Неверный адрес API.');
  if(typeof model!=='string'||!model.trim()||typeof apiKey!=='string'||/[\r\n\0]/.test(apiKey))throw Error('Проверьте модель и ключ.');
  if(!Number.isInteger(context)||context<1024||!Number.isInteger(output)||output<1||output>=context)throw Error('Вывод должен быть меньше контекста.');
  const baseURL=url.href.replace(/\/$/,'');
  let value,filename;
  if(client==='opencode2'){
    filename='opencode.json';value={$schema:'https://opencode.ai/config.json',model:`local/${model}`,providers:{local:{name:'Local llama.cpp',package:'@opencode/ai/providers/openai-compatible',settings:{baseURL,apiKey,encoding:'none',headerTimeout:600000},models:{[model]:{name:model,modelID:model,limit:{context,output}}}}}};
  }else if(client==='opencode1'){
    filename='opencode.json';value={$schema:'https://opencode.ai/config.json',model:`local/${model}`,provider:{local:{name:'Local llama.cpp',npm:'@ai-sdk/openai-compatible',options:{baseURL,apiKey},models:{[model]:{name:model,limit:{context,output}}}}}};
  }else if(client==='hermes'){
    filename='config.yaml';value={model:{provider:'custom',default:model,base_url:baseURL,api_key:apiKey,context_length:context},compression:{enabled:true,threshold:0.7},auxiliary:{compression:{provider:'main'}}};
  }else if(client==='generic'){
    filename='openai-compatible.json';value={base_url:baseURL,model,api_key:apiKey,context_window:context,max_tokens:output};
  }else throw Error('Неизвестный клиент.');
  return {client,filename,value,text:JSON.stringify(value,null,2)+'\n',note:client==='hermes'?'JSON является допустимым YAML. Профиль запускается через HERMES_HOME. Лимит сервера не меняется.':'Сохранение не запускает клиент и не меняет лимит сервера.'};
}
export async function saveClient(input) {
  const result=clientConfig(input);
  const directory=input.directory?cleanPath(input.directory):path.join(DATA,'client-configs',result.client);
  await mkdir(directory,{recursive:true}); const file=path.join(directory,result.filename);
  let text=result.text;
  try{
    const old=await readFile(file,'utf8');
    let previous;try{previous=JSON.parse(old);}catch{throw Error('Существующий JSONC/YAML сохранён без изменений. Экспортируйте новый профиль в отдельную папку.');}
    if(result.client.startsWith('opencode')){
      const field=result.client==='opencode2'?'providers':'provider';
      text=JSON.stringify({...previous,...result.value,[field]:{...previous[field],...result.value[field]}},null,2)+'\n';
    }else if(result.client==='hermes')text=JSON.stringify({...previous,...result.value,model:{...previous.model,...result.value.model}},null,2)+'\n';
    await copyFile(file,file+'.backup-'+Date.now());
  }catch(e){if(e.code!=='ENOENT')throw e;}
  await writeFile(file,text,{mode:0o600});return {...result,text,file,directory};
}
export async function hardwareInfo(){
  let gpus=[];
  try{
    if(process.platform==='win32'){
      const {stdout}=await exec('powershell.exe',['-NoProfile','-Command','Get-CimInstance Win32_VideoController | Select-Object Name,DriverVersion | ConvertTo-Json -Compress'],{windowsHide:true,timeout:10000});
      const raw=JSON.parse(stdout);gpus=(Array.isArray(raw)?raw:[raw]).map(x=>({name:x.Name,driver:x.DriverVersion}));
    }else {const {stdout}=await exec('lspci',[],{timeout:5000});gpus=stdout.split('\n').filter(l=>/VGA|3D controller|Display controller/i.test(l)).map(name=>({name}));}
  }catch{}
  return {platform:process.platform,arch:process.arch,cpu:os.cpus()[0]?.model,threads:os.availableParallelism(),ram:os.totalmem(),gpus,suggestedBackend:gpus.some(g=>/NVIDIA/i.test(g.name))?'cuda':gpus.length?'vulkan':'cpu'};
}
export function createWorkbench({setServer=()=>{}}={}){
  let currentJob=null, serial=0, deviceCache=null,preparingUpdate=false;
  const profiles=new Profiles(validateConfig),setup=new Setup(hardwareInfo);
  const jobs=[], controllers=new Map();
  const serverBusy=()=>jobs.some(j=>j.status==='running'&&serverJobs.has(j.kind));
  function job(kind,fn){
    if(jobs.some(j=>j.status==='running' && (serverJobs.has(kind)?serverJobs.has(j.kind):!serverJobs.has(j.kind))))throw Error('Дождитесь текущей операции этого типа.');
    const controller=new AbortController();
    const item={id:++serial,kind,cancellable:['download','autotune'].includes(kind),status:'running',startedAt:Date.now(),messages:[]};jobs.unshift(item);jobs.splice(10);controllers.set(item.id,controller);currentJob=item;
    const report=message=>{item.messages.push(String(message).slice(0,2000));item.messages=item.messages.slice(-100);};
    Promise.resolve().then(()=>fn(item,report,controller.signal)).then(result=>{item.result=result;item.status='done';},e=>{item.error=e.message;item.code=e.code;item.details=e.details;item.status='error';}).finally(()=>{item.endedAt=Date.now();controllers.delete(item.id);});
    return {job:item.id};
  }
  async function idleGuard(state,body={}){requireIdle(await serverActivity(state),body);}
  async function logTail(){
    const state=await readJson(path.join(LAUNCHERS,'server-state.json'));
    if(!state?.stderr)return {file:null,text:'Пока нет лога сервера.',version:0};
    let h;try{const info=await stat(state.stderr);h=await open(state.stderr,'r');const size=Math.min(info.size,128*1024);const b=Buffer.alloc(size);await h.read(b,0,size,info.size-size);let text=b.toString('utf8');if(info.size>size)text=text.slice(text.indexOf('\n')+1);return {file:state.stderr,text,version:info.mtimeMs};}catch{return {file:state.stderr,text:'Лог недоступен.',version:0};}finally{await h?.close();}
  }
  return {
    busy:serverBusy,
    async get(route,url){
      if(route==='state'){
        const cfg=await settings();const state=await ownedState();
        let responsive=false;if(state)try{responsive=(await fetch(`http://${state.connectHost||'127.0.0.1'}:${state.port}/health`,{signal:AbortSignal.timeout(1200)})).ok;}catch{}
        const plan=(()=>{try{const p=launchPlan(cfg);return {executable:p.executable,args:p.args,env:p.preset.env};}catch(e){return {error:e.message};}})();
        const profileState=await profiles.summary(cfg,state?.launchSettings);
        return {home:APP_HOME,dataDirectory:DATA,cfg,presets:PRESETS,profiles:profileState.profiles,profileState,running:Boolean(state),responsive,pid:state?.process_id,activeConfig:state?.launchSettings||null,plan,jobs,platform:process.platform};
      }
      if(route==='updates')return {release:await checkUpdate(url?.searchParams.get('refresh')==='1'),operation:await updateState()};
      if(route==='update-state')return updateState();
      if(route==='activity')return serverActivity();
      if(route==='setup')return setup.status(url?.searchParams.get('refresh')==='1');
      if(route==='models'){const cfg=await settings();const files=await models(cfg.modelDirs);return {local:await Promise.all(files.map(async file=>({file,name:path.basename(file),size:(await stat(file)).size,maximum:await modelContext(file)}))),catalog:await bonsaiCatalog()};}
      if(route==='files')return {files:await hfFiles(url.searchParams.get('repo')||'')};
      if(route==='logs')return logTail();
      if(route==='hardware')return hardwareInfo();
      if(route==='devices'){
        const cfg=await settings();if(!cfg.server)throw Error('Укажите llama-server.');
        if(deviceCache?.server===cfg.server)return deviceCache;
        const {stdout,stderr}=await exec(cfg.server,['--list-devices'],{windowsHide:true,timeout:15000,maxBuffer:262144});
        deviceCache={server:cfg.server,text:stdout+'\n'+stderr};return deviceCache;
      }
      throw Error('Неизвестный раздел.');
    },
    async post(route,body){
      if(route!=='initialise'&&(preparingUpdate||await isUpdating()))throw Error('Идёт обновление Workbench. Дождитесь завершения.');
      if(route==='update'){if(jobs.some(j=>j.status==='running'))throw Error('Дождитесь завершения текущих операций перед обновлением.');preparingUpdate=true;try{return await startUpdate(body.version);}finally{preparingUpdate=false;}}
      if(route==='browse-path'){
        const kind=body.kind||'directory';if(!['directory','llama','opencode'].includes(kind))throw Error('Неизвестный тип пути.');
        let command,args;if(process.platform==='win32'){command='powershell.exe';args=['-STA','-NoProfile','-ExecutionPolicy','Bypass','-File',fileURLToPath(new URL('../llama-manager/pick-path.ps1',import.meta.url)),'-Kind',kind];}
        else {const {which}=await import('../llama-manager/lib.mjs');command=await which('zenity');if(!command)throw Error('Для окна выбора установите zenity или укажите путь вручную.');args=['--file-selection',...(kind==='directory'?['--directory']:[])];}
        try{const {stdout}=await exec(command,args,{windowsHide:true,timeout:120000,maxBuffer:16384});return {path:stdout.trim()||null};}catch(e){if(e.code===1)return {path:null};throw Error('Не удалось открыть окно выбора на компьютере с панелью. Укажите путь вручную.');}
      }
      if(route==='initialise'){await profiles.initialise();return {ok:true};}
      if(route==='install-plan')return setup.prepare(body);
      if(route==='register-existing')return setup.imported(body);
      if(route==='use-installation'){const result=await setup.draft(body.id);if(result.client){await saveSettings({...result.cfg,opencode:result.item.executable});}return result;}
      if(route==='profile-export')return {text:JSON.stringify(portableValue({version:2,name:body.name||'Мой запуск',cfg:body.cfg},true),null,2)};
      if(route==='client-preview')return clientConfig(body);
      if(route==='client-save')return saveClient(body);
      if(route==='download-connections'){const item=jobs.find(j=>j.id===body.id&&j.kind==='download'&&j.status==='running');if(!item)throw Error('Активная загрузка не найдена.');if(!Number.isInteger(body.connections)||body.connections<1||body.connections>16)throw Error('Число соединений: от 1 до 16.');item.connectionLimit=body.connections;return {connections:item.connectionLimit};}
      if(route==='cancel'){const item=jobs.find(j=>j.id===body.id&&j.status==='running'&&j.cancellable);if(!item)throw Error('Эту операцию нельзя отменить.');controllers.get(item.id)?.abort();return {ok:true};}
      if(serverBusy())throw Error('Дождитесь операции управления сервером.');
      if(route==='settings'){
        const old=await settings(),cfg=validateConfig(body,old);
        await saveJson(path.join(DATA,'settings-backup.json'),old);await saveSettings(cfg);return {ok:true};
      }
      if(route==='profile-save')return profiles.save(body,await settings());
      if(route==='profile-select')return profiles.select(body.id);
      if(route==='profile-delete')return profiles.remove(body.id);
      if(route==='profile-undo')return profiles.undo(body.id);
      if(route==='save-config'){
        const cfg=await settings();
        return profiles.save({id:body.id||undefined,name:body.name||'Мой запуск',cfg:body.cfg,select:true,expectedUpdatedAt:body.expectedUpdatedAt},cfg);
      }
      if(route==='add-folder'){const cfg=await settings();const dir=cleanPath(body.directory||'');if(!(await stat(dir)).isDirectory())throw Error('Папка не найдена.');cfg.modelDirs=[...new Set([...cfg.modelDirs,dir])];await saveSettings(cfg);return {ok:true};}
      if(route==='select-model'){const cfg=await settings();if(!body.file?.toLowerCase().endsWith('.gguf')||!(await stat(body.file)).isFile())throw Error('GGUF не найден.');cfg.model=body.file;cfg.selectedProfileId=null;cfg.modelDirs=[...new Set([...cfg.modelDirs,path.dirname(body.file)])];await saveSettings(cfg);return {ok:true};}
      if(route==='autotune'&&!['generation','prefill','balanced'].includes(body.goal))throw Error('Выберите цель настройки.');
      if(['restart','stop','autotune'].includes(route))await idleGuard(await ownedState(),body);
      if(['start','restart','stop'].includes(route))return job(route,async(item,report)=>{
        const cfg=await settings(),state=await ownedState();
        if(state)await idleGuard(state,body);
        if(route==='stop'){if(!state)throw Error('Собственный сервер не запущен.');report('Остановка сервера…');await stopServer(state.port);return {stopped:true};}
        if(route==='start'&&state)throw Error('Сервер уже запущен. Используйте перезапуск.');
        report('Проверка конфигурации и загрузка модели…');const result=await startServer(cfg,cfg.profile,{}, {force:Boolean(body.interrupt)});setServer(`http://${result.connectHost||'127.0.0.1'}:${result.port}`);report('Сервер готов.');return {pid:result.process_id};
      });
      if(route==='autotune')return job(route,async(item,report,signal)=>{
        const cfg=await settings(),active=await ownedState();if(active){if(active.port!==cfg.port)throw Error('Для автоподбора выберите порт работающего сервера.');await idleGuard(active,body);}
        if(!['generation','prefill','balanced'].includes(body.goal))throw Error('Выберите цель настройки.');
        const best=await tune(cfg,{goal:body.goal,extended:Boolean(body.extended),memorySearch:body.memorySearch!==false,qualityPolicy:body.qualityPolicy||'preserve',modelVariants:(body.modelVariants||[]).map(cleanPath),customTrials:body.customTrials||[],log:report,signal});
        const saved=await profiles.save({name:('Автоподбор · '+path.basename(cfg.model)+' · '+new Date().toLocaleString('ru-RU')).slice(0,80),cfg:best.cfg,select:true},await settings());const recommendations=[];for(const trial of (best.recommendations||[]).slice(0,6)){const item=await profiles.save({name:('На проверку · '+trial.name+' · '+path.basename(trial.cfg.model)).slice(0,80),cfg:trial.cfg,select:false},await settings());recommendations.push({id:item.id,name:item.name,changes:trial.changes});}return {profile:best.name,profileId:saved.id,recommendations,results:best.results,trials:best.trials.map(t=>({name:t.name,ok:t.ok,generation:t.generation,prefill:t.prefill,error:t.error,changes:t.changes,requiresReview:t.requiresReview,modelBytes:t.modelBytes,responseText:t.responseText}))};
      });
      if(route==='refresh-catalog')return job(route,()=>bonsaiCatalog(true).then(c=>({repositories:c.models.length})));
      if(route==='download')return job(route,async(item,report,signal)=>{
        const cfg=await settings(),all=await hfFiles(body.repo);const selected=all.find(f=>f.name===body.file);if(!selected)throw Error('Файл не найден в GGUF-каталоге.');
        const shard=selected.name.match(/^(.*)-(\d{5})-of-(\d{5})\.gguf$/i);
        const group=shard?all.filter(f=>f.name.startsWith(shard[1]+'-')&&f.name.endsWith('-of-'+shard[3]+'.gguf')).sort((a,b)=>a.name.localeCompare(b.name)):[selected];
        if(shard&&group.length!==Number(shard[3]))throw Error('Не все части GGUF найдены.');
        item.connectionLimit??=Math.max(1,Math.min(16,Math.floor(Number(body.connections||cfg.downloadConnections||8))||1));
        const directory=path.join(cfg.downloadDir,body.repo.replace('/','--'));await mkdir(directory,{recursive:true});
        for(const file of group){const meter=progressMeter();report(file.name);await download(hfUrl(body.repo,file.name,file.revision),path.join(directory,path.basename(file.name)),{signal,size:file.size,sha256:file.sha256,connections:item.connectionLimit,getConnections:()=>item.connectionLimit,onProgress:(received,total,extra)=>{item.progress={file:file.name,...meter(received,total,extra)};}});}
        const latest=await settings();latest.modelDirs=[...new Set([...latest.modelDirs,cfg.downloadDir])];await saveSettings(latest);return {directory};
      });
      if(route==='install-dependencies'){const plan=setup.plan(body.planId);return job('dependencies',async(item,report)=>{await installDependencies(plan,{report});return {message:'Повторите проверку установки.'};});}
      if(route==='install')return job(route,async(item,report)=>{
        const cfg=await settings();
        const publicPlan=body.planId?null:await setup.prepare(body);const plan=setup.plan(body.planId||publicPlan.id);
        if(plan.needsDependencies)throw Error('Сначала установите зависимости Linux из шага 2 мастера, затем повторите проверку.');
        item.installPlan=setup.publicPlan(plan);item.stage='prepare';
        const result=await new Promise((resolve,reject)=>{
          const child=spawn(process.execPath,[fileURLToPath(new URL('../llama-manager/install-worker.mjs',import.meta.url))],{windowsHide:true,stdio:['pipe','pipe','pipe']});let partial='',result;const meter=progressMeter();
          child.stdin.end(JSON.stringify({target:plan.target,cfg:{...cfg,installDir:plan.installDir,backend:plan.backend,gpuVendor:plan.gpuVendor,nonInteractive:true,installPlan:plan},source:plan.source}));
          function chunk(data){partial+=data.toString();let i;while((i=partial.indexOf('\n'))>=0){const line=partial.slice(0,i);partial=partial.slice(i+1);if(line.startsWith('RESULT ')){try{result=JSON.parse(line.slice(7));}catch{}}else if(line.startsWith('EVENT ')){try{const event=JSON.parse(line.slice(6));if(event.stage)item.stage=event.stage;if(event.message)report(event.message);if(event.received!==undefined)item.progress=meter(event.received,event.total,event.extra);}catch{}}else if(line.trim())report(line);}}
          child.stdout.on('data',chunk);child.stderr.on('data',chunk);child.once('error',reject);child.once('close',code=>code===0&&result?resolve(result):reject(Error(partial||'Установка завершилась с ошибкой. См. журнал операции.')));
        });
        const installation=await setup.register({...result,target:plan.target,backend:plan.backend,source:plan.source});
        item.stage='done';return {installation,message:'Программа установлена. Нажмите «Использовать» для выбора сборки.'};
      });
      throw Error('Неизвестная операция.');
    }
  };
}
