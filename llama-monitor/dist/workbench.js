(() => {
'use strict';
function setTheme(theme){document.documentElement.dataset.theme=theme;try{localStorage.setItem('llama-theme',theme);}catch{}for(const key of ['light','dark'])document.getElementById('theme-'+key).setAttribute('aria-pressed',String(theme===key));window.dispatchEvent(new Event('resize'));}
for(const key of ['light','dark'])document.getElementById('theme-'+key).onclick=()=>setTheme(key);
setTheme(document.documentElement.dataset.theme||'dark');
document.getElementById('wb-lan-port').textContent=location.port||'80';
const el=id=>document.getElementById(id), form=el('wb-config-form');
let loadedConfigSignature=null;
let siteStopped=false,pendingServerAction=false,interruptResolver=null,interruptSession=0;
const submittedJobs=new Map();
let state=null,modelData=null,shown=40,view='monitor',dirty=false,lastJob=null,logPaused=false,logData=null,profileKey='',configLoaded=false;
let exactArguments=false, argumentRows=[], editingProfileId=null, setupInfo=null, preparedInstall=null, finishedInstallation=null, renderedInstallJob=null;
let profileDialogResolve=null,profileDialogMode='new',profileDialogCfg=null;
const numeric=['context','threads','port','gpuLayers','parallel','batch','ub'];
const size=n=>Number.isFinite(n)?(n/1073741824).toFixed(2)+' ГиБ':'размер уточняется';
async function api(route,body){const res=await fetch('/api/workbench/'+route,{method:body===undefined?'GET':'POST',headers:body===undefined?{}:{'Content-Type':'application/json'},body:body===undefined?undefined:JSON.stringify(body)});const result=await res.json();if(!res.ok)throw Object.assign(Error(result.error||'Ошибка сервера'),{code:result.code,details:result.details});return result;}
function message(text,error=false){el('wb-message').textContent=text;el('wb-message').classList.toggle('error',error);}
function action(fn){return async event=>{event?.preventDefault();try{await fn(event);}catch(e){message(e.message,true);}};}
function downloadText(text,name){const a=document.createElement('a'),url=URL.createObjectURL(new Blob([text],{type:'text/plain;charset=utf-8'}));a.href=url;a.download=name;a.click();setTimeout(()=>URL.revokeObjectURL(url),2000);}
function readConfig(){
 if(!state)throw Error('Дождитесь загрузки настроек.');
 const cfg={...state.cfg,selectedProfileId:editingProfileId}, fields=new FormData(form);
 for(const name of ['server','model','context','threads','port','backend','profile','downloadDir'])cfg[name]=numeric.includes(name)?Number(fields.get(name)):String(fields.get(name));
 cfg.launch={};for(const key of ['gpuLayers','parallel','batch','ub','fa','kvK','kvV'])cfg.launch[key]=numeric.includes(key)?Number(fields.get(key)):String(fields.get(key));
 cfg.launch.env=JSON.parse(fields.get('env')||'{}');cfg.launch.extraArgs=JSON.parse(fields.get('extraArgs')||'[]');
 if(exactArguments){cfg.launch.argsOverride=argumentRows.filter(r=>r.enabled).flatMap(r=>[r.key,...(r.value!==''?[r.value]:[])]).filter(v=>v!=='');cfg.launch.argRows=argumentRows.map(r=>({...r}));let port=8080;for(let i=0;i<cfg.launch.argsOverride.length;i++){const arg=cfg.launch.argsOverride[i];if(arg==='--port')port=Number(cfg.launch.argsOverride[i+1]);else if(arg.startsWith('--port='))port=Number(arg.slice(7));}cfg.port=port;}
 return cfg;
}
function loadConfig(cfg){
 loadedConfigSignature=JSON.stringify(cfg);
 const expand=value=>typeof value==='string'?value==='$WORKBENCH_HOME'?state.home:value.startsWith('$WORKBENCH_HOME/')?state.home+'/'+value.slice(16):value:Array.isArray(value)?value.map(expand):value&&typeof value==='object'?Object.fromEntries(Object.entries(value).map(([k,v])=>[k,expand(v)])):value;cfg=expand(cfg);
 editingProfileId=cfg.selectedProfileId===undefined?(state?.cfg.selectedProfileId||null):cfg.selectedProfileId;loadedProfileVersion=state?.profiles.find(p=>p.id===editingProfileId)?.updatedAt||null;
 const preset=state.presets[cfg.profile]||state.presets.universal;
 const launch={...preset,...cfg.launch};
 const values={...cfg,...launch,gpuLayers:cfg.backend==='cpu'||cfg.profile==='cpu'?0:launch.gpuLayers??99,parallel:launch.parallel??1,kvK:launch.kvK||launch.kv,kvV:launch.kvV||launch.kv,backend:cfg.backend||'vulkan',env:JSON.stringify(launch.env||{},null,2),extraArgs:JSON.stringify(launch.extraArgs||[],null,2)};
 for(const [name,value]of Object.entries(values))if(form.elements.namedItem(name))form.elements.namedItem(name).value=value;
 exactArguments=Array.isArray(cfg.launch?.argsOverride);argumentRows=Array.isArray(cfg.launch?.argRows)?cfg.launch.argRows.map(r=>({...r})):splitArguments(cfg.launch?.argsOverride||[]);renderArguments();
 if(editingProfileId)el('wb-profile').value=editingProfileId;else el('wb-profile').value='preset:'+cfg.profile;
 contextOptions(cfg.model,cfg.context);dirty=false;configLoaded=true;el('wb-config-state').textContent='Настройки сохранены';previewCommand();
}
function contextOptions(file,current){
 const maximum=modelData?.local.find(x=>x.file===file)?.maximum;const values=[];for(let n=1024;n<=(maximum||262144);n*=2)values.push(n);if(maximum&&!values.includes(maximum))values.push(maximum);
 const select=el('wb-context-choice');select.replaceChildren();for(const n of values){const o=new Option((n/1024)+'K · '+n+(n===maximum?' · максимум модели':''),String(n));select.add(o);}select.add(new Option('Максимум модели · 0','0'));select.add(new Option('Своё значение','custom'));select.value=values.includes(Number(current))||Number(current)===0?String(current):'custom';form.elements.context.hidden=select.value!=='custom';
}

function canonicalArguments(c){const l=c.launch;return ['-m',c.model,'--alias','local-model','-ngl',String(c.backend==='cpu'||c.profile==='cpu'?0:l.gpuLayers),'-c',String(c.context),'-t',String(c.threads),'-np',String(l.parallel),'-b',String(l.batch),'-ub',String(l.ub),'-fa',l.fa,'-ctk',l.kvK,'-ctv',l.kvV,'--cache-ram','0','--metrics','--slots','--jinja','--host','127.0.0.1','--port',String(c.port),...l.extraArgs];}
function splitArguments(args){const rows=[];for(let i=0;i<args.length;i++){const key=args[i];let value='';if(i+1<args.length&&(!args[i+1].startsWith('-')||/^-[\d.]+$/.test(args[i+1])))value=args[++i];rows.push({key,value,enabled:true});}return rows;}
function markChanged(){dirty=true;el('wb-config-state').textContent='Есть несохранённые изменения';previewCommand();}
function renderArguments(){
 el('wb-exact-mode-badge').hidden=!exactArguments;el('wb-args-count').textContent=exactArguments?argumentRows.filter(r=>r.enabled).length:'';
 el('wb-arguments-enable').hidden=exactArguments;el('wb-arguments-reset').hidden=!exactArguments;el('wb-arguments-body').hidden=!exactArguments;
 el('wb-argument-note').textContent=exactArguments?'Точный режим: используются только включённые строки ниже. Изменение основного поля обновляет соответствующую строку. Отключённые строки остаются отключёнными, пока ты не изменишь связанное поле.':'Обычный режим: команда собирается из полей формы.';
 const box=el('wb-argument-rows');box.replaceChildren();
 if(!exactArguments)return;
 argumentRows.forEach((row,index)=>{const item=document.createElement('div');item.className='argument-row'+(!row.enabled?' argument-disabled':'');
 const toggle=document.createElement('input');toggle.type='checkbox';toggle.checked=row.enabled;toggle.setAttribute('aria-label','Включить '+(row.key||'параметр '+(index+1)));toggle.onchange=()=>{row.enabled=toggle.checked;item.classList.toggle('argument-disabled',!row.enabled);markChanged();};
 const key=document.createElement('input');key.value=row.key;key.placeholder='--параметр';key.setAttribute('aria-label','Параметр '+(index+1));key.oninput=()=>{row.key=key.value;markChanged();};
 const value=document.createElement('input');value.value=row.value;value.placeholder='Без значения';value.setAttribute('aria-label','Значение '+(index+1));value.oninput=()=>{row.value=value.value;markChanged();};
 const remove=document.createElement('button');remove.type='button';remove.className='argument-remove';remove.textContent='×';remove.setAttribute('aria-label','Удалить '+(row.key||'строку '+(index+1)));remove.onclick=()=>{argumentRows.splice(index,1);renderArguments();markChanged();};
 item.append(toggle,key,value,remove);box.append(item);});
}
function previewCommand(){try{const c=readConfig(),args=exactArguments?c.launch.argsOverride:canonicalArguments(c);el('wb-command').textContent=JSON.stringify(c.launch.env,null,2)+'\n\n'+[c.server,...args].map(v=>JSON.stringify(String(v))).join(' ');}catch(e){el('wb-command').textContent=e.message;}}
async function refreshState(){
 state=await api('state');
 el('wb-app-version').textContent=state.version?'v'+state.version:'Версия неизвестна';
 el('wb-app-version').title='Llama Workbench '+(state.version||'')+' · '+(state.runtime||'');
 el('wb-instance').textContent='Папка этой копии: '+state.home;
 if(configLoaded&&!dirty&&loadedConfigSignature!==JSON.stringify(state.cfg))loadConfig(state.cfg);
 const running=state.running,busy=pendingServerAction||state.jobs.some(j=>j.status==='running'&&['start','stop','restart','autotune','benchmark'].includes(j.kind));
 el('wb-toggle').textContent=running?'Остановить сервер':'Запустить сервер';el('wb-toggle').disabled=busy;
 el('wb-toggle').classList.toggle('danger-button',running);document.querySelector('.server-toolbar').dataset.running=String(running);el('wb-restart').disabled=!running||busy;
 el('wb-server-state').textContent=busy?'Выполняется операция…':running?(state.responsive?'Сервер работает':'Процесс запущен · API не готов'):'Сервер остановлен';
 el('wb-server-detail').textContent=running?`PID ${state.pid} · ${state.responsive?'API отвечает':'загрузка или ожидание ответа'}`:`Следующий запуск: ${state.cfg.model.split(/[\\/]/).at(-1)||'модель не выбрана'} · порт ${state.cfg.port}`;
 if(!configLoaded){if(!location.hash&&(!state.cfg.server||!state.cfg.model))navigate('setup');loadConfig(state.cfg);el('wb-client-form').elements.context.value=state.cfg.context||16384;el('wb-client-form').elements.baseURL.value='http://127.0.0.1:'+state.cfg.port+'/v1';el('wb-client-form').elements.output.value=Math.min(4096,Math.floor((state.cfg.context||16384)/4));}
 const signature=JSON.stringify([state.profiles.map(p=>[p.id,p.updatedAt]),state.profileState?.selectedId]);
 if(profileKey!==signature||!el('wb-profile').options.length){profileKey=signature;const select=el('wb-profile'),old=select.value;select.replaceChildren();const own=document.createElement('optgroup');own.label='Мои профили';for(const p of state.profiles)own.append(new Option(p.name,p.id));if(own.children.length)select.append(own);const templates=document.createElement('optgroup');templates.label='Готовые шаблоны · сохранить под своим именем';for(const [id,p]of Object.entries(state.presets))templates.append(new Option(p.name,'preset:'+id));select.append(templates);const wanted=editingProfileId||state.profileState?.selectedId||old;if([...select.options].some(o=>o.value===wanted))select.value=wanted;}
 renderProfileState();
 const job=state.jobs.find(j=>j.status==='running')||state.jobs[0];if(job?.kind==='install')renderInstallJob(job);el('wb-job').hidden=!job;if(job){el('wb-job-connections').hidden=!(job.kind==='download'&&job.status==='running');el('wb-job-connections-more').disabled=false;el('wb-job-connections-less').disabled=job.connectionLimit<=1;el('wb-job-transfer').textContent=job.progress?[job.progress.sizeText,job.progress.speedText,'Осталось: '+job.progress.etaText,job.progress.connections?'Соединений: '+job.progress.connections:'',job.progress.stage==='verify'?'Проверяем SHA-256…':''].filter(Boolean).join(' · '):'';el('wb-job-cancel').hidden=!(job.cancellable&&job.status==='running');el('wb-job-cancel').dataset.id=job.id;el('wb-job-cancel').textContent=job.kind==='autotune'?'Отменить подбор и восстановить':job.kind==='benchmark'?'Отменить тест и восстановить':'Отменить загрузку';el('wb-job-title').textContent=`${({start:'Запуск',restart:'Перезапуск',stop:'Остановка',download:'Скачивание GGUF',install:'Установка',autotune:'Автоподбор',benchmark:'Бенчмарк','refresh-catalog':'Обновление каталога'})[job.kind]||job.kind} · ${({running:'в процессе',done:'готово',error:'ошибка'})[job.status]}`;el('wb-job-log').textContent=[...job.messages,job.error||'',job.result?.executable||job.result?.directory||''].filter(Boolean).join('\n');const progress=el('wb-job-progress');if(job.progress?.total){progress.value=100*job.progress.received/job.progress.total;el('wb-job-title').textContent+=` · ${progress.value.toFixed(1)}%`;}else if(job.status==='running')progress.removeAttribute('value');else progress.value=job.status==='done'?100:0;
 if(job.status!=='running'&&lastJob!==job.id){lastJob=job.id;if(job.error){message(job.error,true);if(job.code==='CONFIRM_INTERRUPT'&&submittedJobs.has(job.id)){const submitted=submittedJobs.get(job.id);submittedJobs.delete(job.id);void jobRetry(submitted);}}else message('Операция завершена.');if(job.kind==='download'||job.kind==='refresh-catalog')await refreshModels();if(job.kind==='autotune'&&job.result?.trials){const box=el('wb-tune-results');box.replaceChildren();const note=document.createElement('p');note.textContent='Скорость измерена; примеры вывода предназначены для ручной проверки качества. Размер GGUF — размер файла, а не расход VRAM.';box.append(note);for(const t of job.result.trials){const item=document.createElement('article');item.className='panel';const title=document.createElement('strong');title.textContent=t.name+(t.requiresReview?' · изменение точности / своих параметров':'');const details=document.createElement('p');details.textContent=t.ok?'Prefill '+t.prefill.toFixed(1)+' · генерация '+t.generation.toFixed(1)+' ток/с · GGUF '+size(t.modelBytes):t.error;const changes=document.createElement('p');changes.textContent=Object.entries(t.changes||{}).map(([k,v])=>k==='arguments'?'Команда изменена':k==='env'?'Переменные ускорителя изменены':k+': '+v.map(x=>typeof x==='object'?JSON.stringify(x):x).join(' → ')).join('; ');const reply=document.createElement('pre');reply.className='code-preview';reply.textContent=t.responseText||'';item.append(title,details,changes,reply);box.append(item);}}if(job.kind==='autotune'&&!dirty){loadConfig(state.cfg);if(job.result?.recommendations?.length)message('Подбор завершён. Отдельные профили «На проверку» содержат варианты со сменой KV, GGUF или своих параметров. Они не выбраны автоматически.');}if(job.kind==='benchmark')await refreshBenchmarks();if(job.kind==='install')await refreshSetup(true);if(job.kind==='dependencies'&&!job.error)await prepareInstall();}}
}
function finishInterruption(value){const resolve=interruptResolver;interruptResolver=null;interruptSession++;if(el('wb-request-dialog').open)el('wb-request-dialog').close();resolve?.(value);}
function confirmInterruption(route,activity){
 if(interruptResolver)return Promise.resolve(null);const labels={stop:'остановить сервер',restart:'перезапустить сервер',autotune:'начать автоподбор',benchmark:'начать бенчмарк'};const label=labels[route]||'продолжить';
 el('wb-request-title').textContent=activity.status==='unknown'?'Не удалось проверить запросы':'Модель выполняет запрос';
 el('wb-request-description').textContent=(activity.status==='unknown'?'Состояние запросов недоступно. ':'Сейчас обрабатывается запросов: '+activity.activeSlots+'. ')+'Чтобы '+label+', нужно дождаться завершения или прервать запрос. Незавершённые ответы будут оборваны.';
 el('wb-request-force').textContent='Прервать и '+label;el('wb-request-force').onclick=()=>finishInterruption({interrupt:true,interruptFor:activity.identity});el('wb-request-status').textContent='Выбери действие. Без подтверждения запрос продолжит выполняться.';el('wb-request-wait').disabled=false;el('wb-request-wait').textContent='Дождаться завершения';
 el('wb-request-dialog').showModal();el('wb-request-cancel').focus();const session=++interruptSession;
 el('wb-request-wait').onclick=async()=>{el('wb-request-wait').disabled=true;el('wb-request-wait').textContent='Ожидаем завершения…';
  while(interruptResolver&&session===interruptSession){try{const current=await api('activity');if(session!==interruptSession)return;if(['idle','offline'].includes(current.status)){finishInterruption({interrupt:false});return;}activity=current;el('wb-request-force').onclick=()=>finishInterruption({interrupt:true,interruptFor:activity.identity});el('wb-request-status').textContent=current.status==='unknown'?'Связь с моделью недоступна. Проверяем ещё раз…':'Запрос ещё выполняется. Можно отменить действие или прервать запрос.';}catch{el('wb-request-status').textContent='Проверяем связь с менеджером…';}await new Promise(resolve=>setTimeout(resolve,1500));}
 };
 return new Promise(resolve=>{interruptResolver=resolve;});
}
el('wb-request-cancel').onclick=()=>finishInterruption(null);
el('wb-request-dialog').addEventListener('close',()=>{if(interruptResolver)finishInterruption(null);});
async function job(route,body={}){
 const controls=['start','restart','stop','autotune','benchmark'].includes(route);if(controls&&pendingServerAction)throw Error('Сначала выбери действие в окне подтверждения.');if(controls)pendingServerAction=true;
 if(route==='download')body={...body,connections:Number(el('wb-download-connections').value)};if(route==='install'){el('wb-install-confirm').disabled=true;el('wb-install-back').disabled=true;}
 try{for(;;){try{const result=await api(route,body);submittedJobs.set(result.job,{route,body});break;}catch(error){if(error.code!=='CONFIRM_INTERRUPT')throw error;const decision=await confirmInterruption(route,error.details);if(!decision){message('Действие отменено. Запрос модели не прерывался.');return null;}body={...body,...decision};}}
 message('Операция начата. Ход выполнения — выше.');
 }catch(error){if(route==='install'){el('wb-install-confirm').disabled=false;el('wb-install-back').disabled=false;}throw error;}finally{if(controls)pendingServerAction=false;}
 await refreshState();
}

async function jobRetry(submitted){try{await job(submitted.route,submitted.body);}catch(error){message(error.message,true);}}
async function refreshModels(){modelData=await api('models');const variants=el('wb-tune-models'),chosen=[...variants.selectedOptions].map(o=>o.value);variants.replaceChildren();for(const item of modelData.local){const option=new Option(item.name+' · '+size(item.size),item.file);option.selected=chosen.includes(item.file);variants.append(option);}shown=40;renderModels();if(configLoaded)contextOptions(form.elements.model.value,form.elements.context.value);}
function renderModels(){
 if(!modelData)return;const q=el('wb-model-search').value.toLowerCase(),filter=el('wb-model-filter').value;
 const local=modelData.local.filter(x=>(x.name+' '+x.file).toLowerCase().includes(q)).map(x=>({...x,local:true}));
 const catalog=modelData.catalog.models.filter(x=>x.id.toLowerCase().includes(q)||x.files.some(f=>f.toLowerCase().includes(q))).map(x=>({...x,name:x.id}));
 const list=[...(filter!=='catalog'?local:[]),...(filter!=='local'?catalog:[])];
 el('wb-model-summary').textContent=`На диске: ${modelData.local.length} · В каталоге: ${modelData.catalog.models.length} репозиториев · Найдено: ${list.length}`;
 const container=el('wb-model-list');container.replaceChildren();for(const item of list.slice(0,shown)){
 const card=document.createElement('article');card.className='model-card'+(item.file===state?.cfg.model?' selected':'');const text=document.createElement('div'),tags=document.createElement('div');tags.className='model-tags';tags.textContent=item.local?'На диске'+(item.file===state?.cfg.model?' · выбрана':''):(item.official?'PrismML':'Сообщество')+' · '+item.files.length+' GGUF';const title=document.createElement('strong');title.textContent=item.name;const info=document.createElement('p');info.textContent=item.local?`${size(item.size)} · максимум ${item.maximum?item.maximum.toLocaleString('ru-RU'):'не прочитан'} токенов\n${item.file}`:(item.uncensored?'Uncensored · ':'')+'Выбери квантизацию и скачай все части модели';text.append(tags,title,info);const button=document.createElement('button');button.textContent=item.local?(item.file===state?.cfg.model?'Выбрана':'Выбрать'):'Файлы и скачивание';button.disabled=item.local&&item.file===state?.cfg.model;button.onclick=action(async()=>{if(item.local){const draft=readConfig();await api('select-model',{file:item.file});await refreshState();loadConfig({...state.cfg,...draft,model:item.file,modelDirs:state.cfg.modelDirs,selectedProfileId:editingProfileId});syncArgumentField('model');markChanged();renderProfileState();renderModels();navigate('config');message('Модель добавлена в настройки. Сохрани профиль и запусти сервер.');}else await openRepo(item.id);});card.append(text,button);container.append(card);}
 el('wb-model-more').hidden=list.length<=shown;
}
async function openRepo(repo){
 el('wb-repo-panel').hidden=false;el('wb-repo-title').textContent=repo;el('wb-repo-files').textContent='Загрузка списка файлов…';el('wb-repo-panel').scrollIntoView({block:'start'});
 const result=await api('files?repo='+encodeURIComponent(repo));const box=el('wb-repo-files');box.replaceChildren();for(const file of result.files){if(/-0*(?:[2-9]|[1-9]\d+)-of-\d+\.gguf$/i.test(file.name))continue;const row=document.createElement('div');row.className='model-card';const text=document.createElement('div');text.textContent=file.name+' · '+size(file.size);const b=document.createElement('button');b.textContent=/-of-\d+\.gguf$/i.test(file.name)?'Скачать все части':'Скачать';b.onclick=action(()=>job('download',{repo,file:file.name}));row.append(text,b);box.append(row);}if(!box.children.length)box.textContent='GGUF не найдены.';
}
function clientInput(){const f=new FormData(el('wb-client-form')),v=Object.fromEntries(f);v.context=Number(v.context);v.output=Number(v.output);return v;}
async function previewClient(){const value=await api('client-preview',clientInput());el('wb-client-preview').textContent=value.text;el('wb-client-note').textContent=value.note;return value;}
function renderLog(){if(!logData)return;const filter=el('wb-log-filter').value.toLowerCase(),text=logData.text.split('\n').filter(l=>!filter||l.toLowerCase().includes(filter)).join('\n');const box=el('wb-log-text');if(box.textContent!==text){box.textContent=text;if(el('wb-log-follow').checked)box.scrollTop=box.scrollHeight;}el('wb-log-source').textContent=(logPaused?'Пауза · ':'LIVE · ')+(logData.file||'Ожидаем запуск сервера')+' · последние 128 КиБ'+' · '+new Date().toLocaleTimeString('ru-RU');}
async function hardware(){const h=await api('hardware');el('wb-hardware').textContent=`${h.platform} · ${h.arch}\n${h.cpu} · ${h.threads} потоков\nRAM: ${size(h.ram)}\n${h.gpus.map(g=>g.name+(g.driver?' · драйвер '+g.driver:'')).join('\n')||'GPU не определён — выбери backend вручную'}\nПредлагается: ${h.suggestedBackend.toUpperCase()}`;el('wb-install-form').elements.backend.value=h.suggestedBackend;el('wb-install-form').elements.gpuVendor.value=h.gpus.some(g=>/NVIDIA/i.test(g.name))?'nvidia':h.gpus.some(g=>/Intel/i.test(g.name))?'intel':'amd';}
for(const button of document.querySelectorAll('[data-view]'))button.onclick=action(async()=>{view=button.dataset.view;window.scrollTo({top:0,left:0});const titles={monitor:['Обзор','Скорость, контекст и работа модели'],models:['Модели','Файлы на диске и каталог GGUF'],config:['Параметры запуска','Настрой модель и сохрани свой профиль'],logs:['Журнал сервера','Новые события в реальном времени'],clients:['Клиенты','Подключение к локальной модели'],benchmarks:['Бенчмарки','Prefill, генерация и сравнение профилей'],setup:['Установка','Оборудование и сборки llama.cpp']};el('wb-page-title').textContent=titles[view][0];el('wb-page-description').textContent=titles[view][1];history.replaceState(null,'','#'+view);for(const pane of document.querySelectorAll('.wb-view'))pane.hidden=pane.id!=='view-'+view;for(const b of document.querySelectorAll('[data-view]'))if(b===button)b.setAttribute('aria-current','page');else b.removeAttribute('aria-current');if(['models','config'].includes(view)&&!modelData)await refreshModels();if(view==='setup')await refreshSetup();if(view==='benchmarks')await refreshBenchmarks();});
el('wb-job-cancel').onclick=action(async()=>{await api('cancel',{id:Number(el('wb-job-cancel').dataset.id)});message('Загрузка отменяется. Частичный файл сохранится для докачки.');});
el('wb-toggle').onclick=action(()=>{if(!state.running&&dirty)throw Error('Есть несохранённые изменения. Используйте «Сохранить и запустить» в настройках.');return job(state.running?'stop':'start',{});});
el('wb-restart').onclick=action(async()=>{if(dirty)throw Error('Сначала сохраните изменения формы или верните сохранённые настройки.');await job('restart',{});});
el('wb-config-form').onsubmit=action(()=>saveDraft(false));
function syncArgumentField(name){
 if(!exactArguments)return;const map={model:['-m','--model'],context:['-c','--ctx-size'],threads:['-t','--threads'],port:['--port'],gpuLayers:['-ngl','--gpu-layers'],parallel:['-np','--parallel'],batch:['-b','--batch-size'],ub:['-ub','--ubatch-size'],fa:['-fa','--flash-attn'],kvK:['-ctk','--cache-type-k'],kvV:['-ctv','--cache-type-v']};if(!map[name])return;
 const field=form.elements.namedItem(name),rows=argumentRows.filter(r=>map[name].includes(r.key.split('=')[0]));if(rows.length){for(const row of rows){row.key=row.key.split('=')[0];row.value=field.value;row.enabled=true;}}else argumentRows.push({key:map[name][0],value:field.value,enabled:true});renderArguments();
}
form.addEventListener('input',event=>{syncArgumentField(event.target.name);markChanged();renderProfileState();});
el('wb-save-run').onclick=action(()=>saveDraft(true));
form.elements.profile.onchange=()=>{exactArguments=false;renderArguments();const p=state.presets[form.elements.profile.value];for(const k of ['batch','ub','fa'])form.elements[k].value=p[k];form.elements.kvK.value=form.elements.kvV.value=p.kv;form.elements.env.value=JSON.stringify(p.env,null,2);if(form.elements.profile.value==='universal'&&form.elements.backend.value==='cpu')form.elements.backend.value='vulkan';if(form.elements.profile.value==='cpu'){form.elements.backend.value='cpu';form.elements.gpuLayers.value=0;}previewCommand();};
form.elements.backend.onchange=()=>{if(['cuda','hip'].includes(form.elements.backend.value)&&['generation','prefill'].includes(form.elements.profile.value)){form.elements.profile.value='universal';form.elements.profile.onchange();}if(form.elements.backend.value==='cpu'){form.elements.profile.value='cpu';form.elements.profile.onchange();}};
function configTab(name){for(const node of document.querySelectorAll('[data-config-panel]'))node.hidden=node.dataset.configPanel!==name;for(const button of document.querySelectorAll('[data-config-tab]'))button.setAttribute('aria-selected',String(button.dataset.configTab===name));}
for(const button of document.querySelectorAll('[data-config-tab]'))button.onclick=()=>configTab(button.dataset.configTab);
el('wb-open-arguments').onclick=()=>configTab('arguments');
el('wb-arguments-enable').onclick=action(()=>{const c=readConfig();argumentRows=splitArguments(canonicalArguments(c));exactArguments=true;renderArguments();markChanged();});
el('wb-arguments-reset').onclick=()=>{exactArguments=false;renderArguments();markChanged();};
el('wb-argument-add').onclick=()=>{argumentRows.push({key:'',value:'',enabled:true});renderArguments();markChanged();el('wb-argument-rows').lastElementChild.querySelector('input[type=text],input:not([type])')?.focus();};
el('wb-context-choice').onchange=()=>{form.elements.context.hidden=el('wb-context-choice').value!=='custom';if(el('wb-context-choice').value!=='custom'){form.elements.context.value=el('wb-context-choice').value;syncArgumentField('context');markChanged();renderProfileState();}};
el('wb-config-reload').onclick=()=>loadConfig(state.cfg);
async function loadProfileSelection(){
  const id=el('wb-profile').value;
  if(id.startsWith('preset:')){const key=id.slice(7);loadConfig({...readConfig(),selectedProfileId:null,profile:key,backend:key==='cpu'?'cpu':key==='generation'||key==='prefill'?'vulkan':form.elements.backend.value,launch:{}});markChanged();message('Шаблон открыт. Настрой параметры и сохрани новый профиль.');}
  else{await api('profile-select',{id});await refreshState();loadConfig(state.cfg);message('Профиль выбран для следующего запуска. Работающий сервер пока не изменён.');}
  renderProfileState();
}
el('wb-profile').onchange=action(loadProfileSelection);
el('wb-profile-load').onclick=action(loadProfileSelection);
el('wb-profile-new').onclick=action(()=>profileDialog('new','',readConfig()));
el('wb-profile-copy').onclick=action(()=>profileDialog('new',(currentProfile()?.name||'Мой запуск')+' · копия',readConfig()));
el('wb-profile-rename').onclick=action(async()=>{const p=currentProfile();if(!p)throw Error('Сначала открой свой профиль.');return profileDialog('rename',p.name,p.cfg);});
el('wb-profile-undo').onclick=action(async()=>{if(!editingProfileId)throw Error('Сначала открой свой профиль.');await api('profile-undo',{id:editingProfileId});await refreshState();loadConfig(state.cfg);renderProfileState();message('Предыдущая версия восстановлена. Работающий сервер не перезапускался.');});
el('wb-profile-delete').onclick=action(async()=>{const id=editingProfileId;if(!id)throw Error('Сначала открой свой профиль.');await api('profile-delete',{id});editingProfileId=null;await refreshState();loadConfig(state.cfg);message('Профиль удалён. Текущие параметры остались в форме.');});
el('wb-export-profile').onclick=action(async()=>downloadText((await api('profile-export',{name:currentProfile()?.name||'Мой запуск',cfg:readConfig()})).text,'llama-profile.json'));
el('wb-import-profile').onchange=action(async()=>{const file=el('wb-import-profile').files[0];if(!file)return;if(file.size>65536)throw Error('Файл профиля слишком большой.');const p=JSON.parse(await file.text());if(!p.cfg||typeof p.cfg!=='object')throw Error('В файле нет cfg.');loadConfig({...state.cfg,...p.cfg,selectedProfileId:null});markChanged();await profileDialog('new',p.name||'Импортированный профиль',readConfig());});
el('wb-refresh-models').onclick=action(refreshModels);el('wb-model-search').oninput=()=>{shown=40;renderModels();};el('wb-model-filter').onchange=()=>{shown=40;renderModels();};el('wb-model-more').onclick=()=>{shown+=40;renderModels();};
el('wb-add-folder').onclick=action(async()=>{const directory=el('wb-model-folder').value.trim();if(!directory)throw Error('Укажите папку или GGUF.');await api(/\.gguf$/i.test(directory)?'select-model':'add-folder',/\.gguf$/i.test(directory)?{file:directory}:{directory});await refreshState();await refreshModels();if(!dirty)loadConfig(state.cfg);});
el('wb-catalog-refresh').onclick=action(()=>job('refresh-catalog',{}));el('wb-repo-form').onsubmit=action(async()=>{const result=await api('search-models?q='+encodeURIComponent(el('wb-repo-form').elements.repo.value.trim()));const box=el('wb-hf-results');box.replaceChildren();if(!result.models.length)box.textContent='GGUF не найдены. Попробуй другое название.';for(const m of result.models){const row=document.createElement('article');row.className='model-card';const title=document.createElement('strong');title.textContent=m.id;const button=document.createElement('button');button.textContent='Выбрать GGUF';button.onclick=action(()=>openRepo(m.id));row.append(title,button);box.append(row);}});el('wb-repo-close').onclick=()=>{el('wb-repo-panel').hidden=true;};
el('wb-log-pause').onclick=()=>{logPaused=!logPaused;el('wb-log-pause').textContent=logPaused?'Продолжить':'Приостановить';renderLog();};el('wb-log-filter').oninput=renderLog;el('wb-log-save').onclick=()=>downloadText(logData?.text||'','llama-server.log');
el('wb-client-form').onsubmit=action(previewClient);el('wb-client-save').onclick=action(async()=>{const result=await api('client-save',clientInput());el('wb-client-preview').textContent=result.text;el('wb-client-note').textContent=result.note;el('wb-client-path').hidden=false;el('wb-client-path').textContent='Сохранено: '+result.file+(result.client==='hermes'?'\nДля этого отдельного профиля укажи HERMES_HOME='+result.directory:result.client.startsWith('opencode')?'\nДальше: открой терминал в папке '+result.directory+' и запусти OpenCode. Сервер модели должен быть запущен.':'\nПеренеси адрес API, имя модели и ключ в настройки своего приложения.');message('Конфигурация сохранена.');});el('wb-client-download').onclick=action(async()=>{const result=await previewClient();downloadText(result.text,result.filename);});
el('wb-hardware-refresh').onclick=action(()=>refreshSetup(true));el('wb-devices').onclick=action(async()=>{el('wb-device-list').textContent='Проверяем сборку…';el('wb-device-list').textContent=(await api('devices')).text;});
el('wb-tune-form').onsubmit=action(()=>{if(dirty)throw Error('Сначала сохраните профиль: автоподбор использует сохранённые параметры.');return job('autotune',{goal:el('wb-tune-form').elements.goal.value,extended:el('wb-tune-form').elements.extended.checked,memorySearch:el('wb-tune-form').elements.memorySearch.checked,qualityPolicy:el('wb-tune-form').elements.qualityPolicy.value,modelVariants:[...el('wb-tune-models').selectedOptions].map(o=>o.value),customTrials:JSON.parse(el('wb-tune-form').elements.customTrials.value||'[]')});});
el('wb-install-form').onsubmit=action(prepareInstall);
function currentProfile(){return state?.profiles.find(p=>p.id===editingProfileId)||null;}
let loadedProfileVersion=null;
function renderProfileState(){
 if(!state)return;const p=currentProfile(),saved=state.profileState;
 for(const id of ['wb-profile-rename','wb-profile-delete','wb-profile-undo'])el(id).disabled=!p;
 const heading=el('wb-profile-action-name');if(heading)heading.textContent=p?'Открыт: '+p.name:'Новый профиль';
 const box=el('wb-profile-lifecycle');box.replaceChildren();
 const values=[['В форме',p?.name||'Новый профиль',dirty?'Есть несохранённые изменения':'Параметры сохранены'],['Следующий запуск',saved?.selectedName||'Без профиля','Выбирается после сохранения профиля'],['Сервер',state.running?(saved?.runningMatches?'Использует сохранённые параметры':'Работает с другими параметрами'):'Остановлен',state.running?'Изменится только при перезапуске':'Запустится по кнопке ниже']];
 for(const [label,title,note]of values){const card=document.createElement('div'),small=document.createElement('span'),strong=document.createElement('strong'),help=document.createElement('small');small.textContent=label;strong.textContent=title;help.textContent=note;card.append(small,strong,help);box.append(card);}
 el('wb-config-save').textContent=p?'Сохранить профиль':'Сохранить как профиль';el('wb-save-run').textContent=state.running?'Сохранить и перезапустить':'Сохранить и запустить';
}
function profileDialog(mode,name,cfg){
 const dialog=el('wb-profile-dialog');if(dialog.open)return Promise.resolve(null);profileDialogMode=mode;profileDialogCfg=structuredClone(cfg);el('wb-profile-name').value=name;
 el('wb-profile-dialog-title').textContent=mode==='rename'?'Переименовать профиль':'Сохранить новый профиль';
 el('wb-profile-dialog-help').textContent=mode==='rename'?'Изменится только название. Работающая модель продолжит работу.':'Профиль сохранит параметры из формы и будет выбран для следующего запуска. Работающая модель не перезапустится.';
 dialog.showModal();el('wb-profile-name').focus();return new Promise(resolve=>{profileDialogResolve=resolve;});
}
el('wb-profile-dialog-form').onsubmit=action(async()=>{
 const button=el('wb-profile-dialog-save');if(button.disabled)return;button.disabled=true;
 try{const p=currentProfile(),name=el('wb-profile-name').value.trim();const result=await api('profile-save',{id:profileDialogMode==='rename'?p?.id:undefined,name,cfg:profileDialogCfg,select:profileDialogMode!=='rename',expectedUpdatedAt:profileDialogMode==='rename'?p?.updatedAt:undefined});await refreshState();
 if(profileDialogMode!=='rename'){loadConfig(state.cfg);el('wb-profile').value=result.id;loadedProfileVersion=result.updatedAt;}
 renderProfileState();const resolve=profileDialogResolve;profileDialogResolve=null;el('wb-profile-dialog').close();resolve?.(result);message(profileDialogMode==='rename'?'Профиль переименован.':'Профиль сохранён и выбран для следующего запуска.');
 }finally{button.disabled=false;}
});
el('wb-profile-dialog-cancel').onclick=()=>el('wb-profile-dialog').close();
el('wb-profile-dialog').addEventListener('close',()=>{profileDialogResolve?.(null);profileDialogResolve=null;});
async function saveDraft(run){
 let saved,p=currentProfile();
 if(!p)saved=await profileDialog('new','',readConfig());
 else {saved=await api('save-config',{id:p.id,name:p.name,cfg:readConfig(),expectedUpdatedAt:loadedProfileVersion||p.updatedAt});await refreshState();loadConfig(state.cfg);loadedProfileVersion=saved.updatedAt;renderProfileState();}
 if(!saved)return;
 if(run)await job(state.running?'restart':'start',{});else message('Профиль сохранён. Чтобы применить его к модели, нажми «Сохранить и '+(state.running?'перезапустить':'запустить')+'».');
}
function navigate(name){document.querySelector('[data-view="'+name+'"]').click();}
function setInstallStep(step){for(const node of document.querySelectorAll('[data-install-step]')){const n=Number(node.dataset.installStep);node.classList.toggle('current',n===step);node.classList.toggle('done',n<step);}}
function resetInstall(target){if(state?.jobs.some(j=>j.kind==='install'&&j.status==='running')){message('Дождись завершения текущей установки.');return;}el('wb-install-back').disabled=false;preparedInstall=null;finishedInstallation=null;el('wb-install-form').hidden=false;el('wb-install-review').hidden=true;el('wb-install-finish').hidden=true;el('wb-install-progress').hidden=true;el('wb-install-form').elements.target.value=target||'llama';setInstallStep(1);renderInstallPurpose();el('wb-install-form').scrollIntoView({block:'center',behavior:'smooth'});}
function renderInstallPurpose(){const isLlama=el('wb-install-form').elements.target.value==='llama';el('wb-build-options').hidden=!isLlama;
 const target=el('wb-install-form').elements.target.value;
 el('wb-install-purpose').textContent=target==='llama'?'Нужна для запуска GGUF. После установки выберешь модель и профиль. Если программа уже найдена, переустанавливать её не обязательно.':'Дополнительный клиент для работы с кодом. Сначала запусти локальную модель, затем настрой подключение в разделе «Клиенты».';
 if(setupInfo){const r=setupInfo.recommendation;el('wb-install-recommendation').textContent=target==='llama'?`Предлагается: ${r.source==='prism'?'PrismML для Bonsai':'llama.cpp от ggml-org'} · ${r.backend.toUpperCase()}. Выбор можно изменить ниже.`:'Будет скачан официальный OpenCode CLI для '+(setupInfo.platform==='win32'?'Windows':'Linux')+'. Авторизация и запуск клиента выполняются отдельно.';}
}
async function refreshSetup(refresh=false){
 const firstSetup=!setupInfo;setupInfo=await api('setup'+(refresh?'?refresh=1':''));
 el('wb-system-home').textContent='Этот компьютер: '+setupInfo.system.name+' · Домашняя папка Workbench: '+setupInfo.home+' · Windows / Arch / Fedora / Debian / Ubuntu / openSUSE';
 const h=setupInfo.hardware;el('wb-hardware').textContent=`${h.platform} · ${h.arch}\n${h.cpu} · ${h.threads} потоков\nRAM: ${size(h.ram)}\n${h.gpus.map(g=>g.name).join('\n')}`;
 if(!el('wb-install-form').elements.installDir.value)el('wb-install-form').elements.installDir.value=setupInfo.installDir;
 el('wb-install-form').elements.gpuVendor.value=setupInfo.recommendation.gpuVendor;
 if(firstSetup)el('wb-install-form').elements.source.value=setupInfo.recommendation.source;
 renderInstallPurpose();
 const checklist=el('wb-setup-checklist');checklist.replaceChildren();
 const checks=[['llama.cpp',setupInfo.tools.llama.status==='ready','setup'],['Модель GGUF',setupInfo.model.ready,'models'],['Профиль запуска',Boolean(state?.profileState?.selectedId),'config'],['Запуск модели',Boolean(state?.running),'config']];
 checks.forEach(([label,ready,target],i)=>{const b=document.createElement('button');b.type='button';b.className='checklist-item'+(ready?' complete':'');const status=document.createElement('span');status.textContent=ready?'✓':String(i+1);const text=document.createElement('strong');text.textContent=label;const small=document.createElement('small');small.textContent=ready?'Готово':'Настроить';b.append(status,text,small);b.onclick=()=>navigate(target);checklist.append(b);});
 const box=el('wb-tool-cards');box.replaceChildren();for(const target of ['llama','opencode']){
 const tool=setupInfo.tools[target],card=document.createElement('article');card.className='panel tool-card';const title=document.createElement('h3');title.textContent=target==='llama'?'llama.cpp':'OpenCode CLI';const badge=document.createElement('span');badge.className='tool-status '+tool.status;badge.textContent=tool.status==='ready'?'Готов к работе':tool.status==='broken'?'Не запускается':'Не установлен';
 const description=document.createElement('p');description.textContent=tool.status==='broken'?tool.error:tool.status==='ready'?(tool.version||'Проверка пройдена'):target==='llama'?'Программа для запуска моделей GGUF.':'Клиент для работы с проектами. Не обязателен для модели.';
 const file=document.createElement('p');file.className='path-note';file.textContent=tool.file||'Путь появится после установки';file.title=tool.file||'';
 const actions=document.createElement('div');actions.className='form-row';const install=document.createElement('button');install.textContent=tool.status==='ready'?'Установить другую копию':'Установить';install.className=tool.status==='ready'?'':'primary';install.onclick=()=>resetInstall(target);actions.append(install);
 if(tool.status==='ready'){const next=document.createElement('button');next.textContent=target==='llama'?'Перейти к моделям':'Настроить подключение';next.onclick=()=>navigate(target==='llama'?'models':'clients');actions.append(next);}
 card.append(title,badge,description,file,actions);box.append(card);
 }
 const inventory=el('wb-install-list');inventory.replaceChildren();if(!setupInfo.installations.length){inventory.textContent='Дополнительных установок пока нет. Уже выбранные программы показаны выше.';}
 for(const item of setupInfo.installations){const row=document.createElement('div');row.className='installation-row';const text=document.createElement('div'),title=document.createElement('strong'),path=document.createElement('p');title.textContent=(item.target==='llama'?'llama.cpp':'OpenCode CLI')+' · '+(item.backend==='auto'?'своя сборка':item.backend.toUpperCase());path.className='path-note';path.textContent=item.executable;text.append(title,path);const button=document.createElement('button');button.textContent='Использовать';button.onclick=action(()=>chooseInstallation(item.id));row.append(text,button);inventory.append(row);}
}
async function prepareInstall(event){
 event?.preventDefault();const button=el('wb-install-prepare');button.disabled=true;button.textContent='Проверяем зависимости…';
 try{preparedInstall=await api('install-plan',Object.fromEntries(new FormData(el('wb-install-form'))));const p=preparedInstall;el('wb-install-form').hidden=true;el('wb-install-review').hidden=false;el('wb-install-finish').hidden=true;el('wb-install-progress').hidden=true;setInstallStep(2);
 const summary=el('wb-install-summary');summary.replaceChildren();const rows=[['Программа',p.target==='llama'?'llama.cpp':'OpenCode CLI'],['Выпуск',p.version],['Ускорение',p.target==='llama'?p.backend.toUpperCase():'Не требуется'],['Скачивание',p.totalBytes?size(p.totalBytes):p.files.length?'Размер уточняется сервером':'Исходники и сборка'],['Папка',p.installDir],...(p.method==='source'?[['Способ','Локальная сборка из исходников'],['Репозиторий',p.build.repository||(p.source==='prism'?'https://github.com/PrismML-Eng/llama.cpp':'https://github.com/ggml-org/llama.cpp')],['Ветка / тег',p.build.ref||'Основная ветка'],['CMake',p.build.cmakeArgs.join('\n')||'Параметры выбранного ускорителя'],['Потоки сборки',String(p.build.parallel)]]:[])];
 for(const [key,value]of rows){const row=document.createElement('div'),dt=document.createElement('dt'),dd=document.createElement('dd');dt.textContent=key;dd.textContent=value;row.append(dt,dd);summary.append(row);}
 el('wb-dependencies-download').hidden=!p.needsDependencies||!p.dependencyScript;el('wb-dependencies-install').hidden=!p.needsDependencies||!p.dependencies?.commands?.length;el('wb-dependencies-install').disabled=state?.jobs.some(j=>j.kind==='dependencies'&&j.status==='running');el('wb-install-files').textContent=p.files.map(f=>f.name).join('\n');el('wb-install-dependencies').hidden=!p.needsDependencies;el('wb-install-missing').textContent=(p.needsDependencies?'Не найдены зависимости: '+p.missing.join(', '):'')+' '+(p.notes||[]).join(' ');el('wb-install-dependencies').hidden=!p.needsDependencies&&!p.notes?.length;el('wb-install-confirm').disabled=p.needsDependencies;el('wb-install-confirm').textContent='Установить '+(p.target==='llama'?'llama.cpp':'OpenCode CLI');
 }finally{button.disabled=false;button.textContent='Проверить и продолжить';}
}
function renderInstallJob(job){
 const labels={prepare:'Подготовка',download:'Скачивание файлов',extract:'Распаковка',build:'Сборка программы',runtime:'Подготовка CUDA DLL',verify:'Проверка запуска',done:'Готово'};
 if(job.status==='running'){el('wb-install-progress').hidden=false;el('wb-install-progress-label').textContent=labels[job.stage]||'Установка';el('wb-install-confirm').disabled=true;const progress=el('wb-install-progress-meter');if(job.progress?.total){progress.value=100*job.progress.received/job.progress.total;el('wb-install-progress-detail').textContent=[job.progress.sizeText,job.progress.speedText,'Осталось: '+job.progress.etaText].join(' · ');}else{progress.removeAttribute('value');el('wb-install-progress-detail').textContent='Дождись завершения текущего этапа.';}}
 else if(job.status==='done'&&job.result?.installation&&renderedInstallJob!==job.id){renderedInstallJob=job.id;finishedInstallation=job.result.installation;el('wb-install-form').hidden=true;el('wb-install-review').hidden=true;el('wb-install-progress').hidden=true;el('wb-install-finish').hidden=false;setInstallStep(3);el('wb-install-result').textContent=(finishedInstallation.target==='llama'?'llama.cpp':'OpenCode CLI')+' прошёл проверку запуска. '+(finishedInstallation.version||'');el('wb-install-result-path').textContent=finishedInstallation.executable;}
 else if(job.status==='error'){el('wb-install-progress').hidden=true;el('wb-install-confirm').disabled=false;el('wb-install-back').disabled=false;}
}
async function chooseInstallation(id){const result=await api('use-installation',{id});await refreshState();if(result.client){navigate('clients');message('OpenCode выбран. Теперь сохрани подключение к локальному серверу в разделе «Клиенты».');}else{loadConfig(result.cfg);loadedProfileVersion=null;markChanged();renderProfileState();navigate(result.cfg.model?'config':'models');message(result.cfg.model?'Сборка подставлена в форму. Проверь параметры и сохрани отдельный профиль. Текущий запуск не изменён.':'Сборка выбрана в форме. Теперь скачай или выбери модель GGUF, затем сохрани профиль запуска.');}}
el('wb-install-form').elements.target.onchange=renderInstallPurpose;
el('wb-install-confirm').onclick=action(async()=>{if(!preparedInstall)throw Error('Сначала выполни проверку установки.');await job('install',{planId:preparedInstall.id});});
el('wb-install-back').onclick=()=>resetInstall(el('wb-install-form').elements.target.value);
el('wb-install-again').onclick=()=>resetInstall();
el('wb-install-use').onclick=action(()=>chooseInstallation(finishedInstallation.id));
el('wb-dependencies-install').onclick=action(async()=>{if(!preparedInstall)return;await job('install-dependencies',{planId:preparedInstall.id});});
el('wb-dependencies-download').onclick=()=>downloadText(preparedInstall.dependencyScript,'Install-Dependencies.sh');
el('wb-register-form').onsubmit=action(async()=>{await api('register-existing',Object.fromEntries(new FormData(el('wb-register-form'))));await refreshSetup(true);message('Программа проверена и добавлена в список установок. Выбери «Использовать», чтобы перейти к настройке.');});


// File dialogs open on the computer running the manager; text paths work over LAN too.
for(const [formId,name,kind] of [['wb-install-form','installDir','directory'],['wb-register-form','file','llama'],['wb-client-form','directory','directory']]){
 const field=el(formId).elements[name],wrap=document.createElement('span'),button=document.createElement('button');wrap.className='path-picker';field.before(wrap);wrap.append(field,button);button.type='button';button.textContent='Выбрать…';button.title='Открыть окно выбора на компьютере с панелью';button.onclick=action(async()=>{button.disabled=true;message('Окно выбора открывается на компьютере с панелью.');try{const result=await api('browse-path',{kind});if(result.path){field.value=result.path;field.dispatchEvent(new Event('input',{bubbles:true}));}}finally{button.disabled=false;}});
}

el('wb-site-stop').onclick=action(async()=>{await api('site-stop',{});siteStopped=true;const stopped=document.createElement('div');stopped.className='site-stopped';stopped.textContent='Сайт выключен. '+(state?.running?'Модель продолжает работать. ':'Сервер модели остаётся остановленным. ')+'Включить сайт можно из терминального меню или через LLAMA.cmd / llama.sh.';document.body.append(stopped);});
window.addEventListener('workbench-context',async event=>{try{if(dirty)throw Error('Сохрани изменения формы перед изменением контекста.');loadConfig({...state.cfg,context:event.detail.context});syncArgumentField('context');markChanged();navigate('config');await saveDraft(true);}catch(error){message(error.message,true);}});
async function poll(){if(siteStopped)return;try{await refreshState();}catch(e){el('wb-server-state').textContent='Нет связи с менеджером';el('wb-toggle').disabled=el('wb-restart').disabled=true;}setTimeout(poll,2500);}
async function logs(){if(siteStopped)return;try{if(view==='logs'&&!logPaused){logData=await api('logs');renderLog();}}catch(e){el('wb-log-source').textContent=e.message;}setTimeout(logs,800);}
let updateRelease=null,updating=false;
el('wb-update-check').onclick=action(async()=>{el('wb-update-status').textContent='Проверяем GitHub…';try{const result=await api('updates?refresh=1');updateRelease=result.release;el('wb-update-status').textContent='Установлена '+updateRelease.current+' · последняя '+updateRelease.latest+(updateRelease.available?' · доступно обновление':' · обновлений нет');el('wb-update-notes').textContent=updateRelease.notes;el('wb-update-notes').hidden=!updateRelease.notes;el('wb-update-install').hidden=!updateRelease.available;el('wb-update-install').textContent='Обновить до '+updateRelease.latest;}catch(error){el('wb-update-status').textContent=error.message;throw error;}});
el('wb-update-install').onclick=action(async()=>{if(!updateRelease?.available)return;el('wb-update-install').disabled=true;try{await api('update',{version:updateRelease.latest});updating=true;await observeUpdate();}catch(error){el('wb-update-install').disabled=false;throw error;}});
async function observeUpdate(){try{const operation=await api('update-state');if(operation.status==='running'){updating=true;el('wb-update-install').disabled=true;el('wb-update-status').textContent=operation.stage;}else if(operation.status==='done'){el('wb-update-status').textContent='Установлена версия '+operation.version;el('wb-update-install').hidden=true;if(updating){sessionStorage.setItem('workbench-updated',operation.id);location.reload();return;}}else if(operation.status==='error'){el('wb-update-status').textContent=operation.error;el('wb-update-install').disabled=false;updating=false;}}catch{if(updating)el('wb-update-status').textContent='Установка обновления. Ожидаем подключения к сайту…';}setTimeout(observeUpdate,2000);}
observeUpdate();
api('initialise',{}).then(poll).catch(error=>{message(error.message,true);poll();});logs();
document.querySelector('.app-logo').onclick=event=>{event.preventDefault();document.querySelector('[data-view=monitor]').click();};
async function changeConnections(increase){const j=state?.jobs.find(j=>j.kind==='download'&&j.status==='running');if(!j)return;const current=j.connectionLimit||j.progress?.connections||8,connections=increase?current*2:Math.max(1,Math.floor(current/2));await api('download-connections',{id:j.id,connections});j.connectionLimit=connections;await refreshState();}
el('wb-job-connections-more').onclick=action(()=>changeConnections(true));el('wb-job-connections-less').onclick=action(()=>changeConnections(false));

function benchNumber(n){return Number.isFinite(n)?n.toFixed(1):'—';}
async function refreshBenchmarks(){
 if(!state)await refreshState();
 const select=el('wb-bench-profiles'),chosen=[...select.selectedOptions].map(o=>o.value);select.replaceChildren();for(const p of state?.profiles||[])select.add(new Option(p.name,p.id,false,chosen.includes(p.id)));
 if(!state)await refreshState();
 const data=await api('benchmarks'),box=el('wb-bench-history');box.replaceChildren();if(!data.reports.length)box.textContent='Результатов пока нет. Настрой тест и запусти бенчмарк.';
 for(const r of data.reports){const card=document.createElement('article');card.className='panel';const title=document.createElement('h3');title.textContent=new Date(r.startedAt).toLocaleString('ru-RU')+' · '+({done:'Завершён',partial:'Есть ошибки замеров',error:'Ошибка',cancelled:'Отменён',running:'В процессе'}[r.status]||r.status);card.append(title);const detail=document.createElement('p');detail.textContent=r.error||r.note;card.append(detail);if(r.restoreError){const error=document.createElement('p');error.textContent=r.restoreError;card.append(error);}
 const wrap=document.createElement('div');wrap.style.overflowX='auto';const table=document.createElement('table');const header=document.createElement('tr');for(const name of ['Профиль / вход / вывод','Загрузка, с','Первый prefill / генерация','Прогретый prefill','Прогретая генерация']){const th=document.createElement('th');th.textContent=name;header.append(th);}table.append(header);
 for(const row of r.rows){const tr=document.createElement('tr');for(const text of [row.profile+' · '+row.prompt+' / '+row.output+' · контекст '+row.cfg.context+' · '+row.cfg.backend,benchNumber(row.loadSeconds),row.ok?benchNumber(row.first.prompt_per_second)+' / '+benchNumber(row.first.predicted_per_second):row.error,...['prefill','generation'].map(k=>row.ok?benchNumber(row[k].mean)+' ток/с · '+benchNumber(row[k].min)+'–'+benchNumber(row[k].max):'—')]){const td=document.createElement('td');td.textContent=text;tr.append(td);}table.append(tr);}wrap.append(table);card.append(wrap);
 const json=document.createElement('button');json.textContent='Сохранить JSON';json.onclick=()=>downloadText(JSON.stringify(r,null,2),'benchmark-'+r.id+'.json');const csv=document.createElement('button');csv.textContent='Сохранить CSV';csv.onclick=()=>{const fields=['profile','prompt','output','prefill_mean','prefill_min','prefill_max','generation_mean','generation_min','generation_max','error'];const lines=[fields,...r.rows.map(t=>[t.profile,t.prompt,t.output,t.prefill?.mean,t.prefill?.min,t.prefill?.max,t.generation?.mean,t.generation?.min,t.generation?.max,t.error])];downloadText('\uFEFF'+lines.map(line=>line.map(v=>'"'+String(v??'').replaceAll('"','""')+'"').join(',')).join('\r\n'),'benchmark-'+r.id+'.csv');};card.append(json,csv);box.append(card);}
}
el('wb-bench-refresh').onclick=action(refreshBenchmarks);
el('wb-bench-form').onsubmit=action(()=>{if(dirty)throw Error('Сначала сохрани настройки профиля.');const f=el('wb-bench-form');return job('benchmark',{prompts:f.elements.prompts.value.split(',').map(s=>Number(s.trim())),output:Number(f.elements.output.value),repeats:Number(f.elements.repeats.value),profileIds:[...el('wb-bench-profiles').selectedOptions].map(o=>o.value)});});
const initial=location.hash.slice(1);if(['models','config','logs','clients','setup','benchmarks'].includes(initial))document.querySelector('[data-view="'+initial+'"]').click();
})();
