import {validateModelVariants,ggufIdentity,configDifferences,canApplyTrial,modelBytes} from './tuning-space.mjs';
import path from 'node:path';
import os from 'node:os';
import net from 'node:net';
import {DATA,PRESETS,saveJson,startServer,stopServer,serverRequest,configurationFingerprint,ownedState} from './lib.mjs';
import {argumentRows,synchronizeLaunch} from './launch-config.mjs';

const flags={batch:['-b','--batch-size'],ub:['-ub','--ubatch-size'],fa:['-fa','--flash-attn'],threads:['-t','--threads'],port:['--port'],host:['--host'],model:['-m','--model'],kvK:['-ctk','--cache-type-k'],kvV:['-ctv','--cache-type-v'],gpuLayers:['-ngl','--gpu-layers','--n-gpu-layers']};
export function trialConfig(cfg,changes={}){
 const next=structuredClone(cfg),preset=PRESETS[cfg.profile]||PRESETS.universal;
 next.profile=cfg.backend==='cpu'||cfg.profile==='cpu'?'cpu':'universal';
 next.launch={...preset,...next.launch,env:{...preset.env,...next.launch?.env}};
 // Materialize the user's cache types before replacing the template.
 next.launch.kvK=next.launch.kvK||next.launch.kv;next.launch.kvV=next.launch.kvV||next.launch.kv;
 delete next.launch.name;delete next.launch.kv;
 for(const [field,value]of Object.entries(changes)){
  if(field==='env'){next.launch.env={...next.launch.env,...value};continue;}
  if(field==='appendArgs'){if(!Array.isArray(value)||value.some(v=>typeof v!=='string'))throw Error('appendArgs должен быть массивом строк');if(next.launch.argsOverride){next.launch.argsOverride.push(...value);next.launch.argRows=[...argumentRows(next.launch.argsOverride),...(next.launch.argRows||[]).filter(r=>!r.enabled)];}else next.launch.extraArgs=[...(next.launch.extraArgs||[]),...value];continue;}
  if(['threads','port','model'].includes(field))next[field]=value;else if(field==='host')next.connectHost=value;else next.launch[field]=value;
  if(Array.isArray(next.launch.argsOverride)){
   const rows=argumentRows(next.launch.argsOverride),names=flags[field];if(!names)throw Error('Unsupported tuning parameter');
   let found=false;for(const row of rows)if(names.includes(row.key.split('=')[0])){row.key=row.key.split('=')[0];row.value=String(value);found=true;}
   if(!found)rows.push({key:names[0],value:String(value),enabled:true});
   next.launch.argsOverride=rows.flatMap(r=>[r.key,...(r.value!==''?[r.value]:[])]);next.launch.argRows=[...rows,...(next.launch.argRows||[]).filter(r=>!r.enabled).map(r=>({...r}))];
  }
 }
 return synchronizeLaunch(next);
}
export function tuningCandidates(cfg,{extended=false,threads=os.availableParallelism(),memorySearch=false,modelVariants=[],customTrials=[],blocks=32}={}){
 const base=trialConfig(cfg),b=base.launch.batch,u=base.launch.ub;
 const list=[{name:'Исходные параметры',cfg:structuredClone(cfg)},
  {name:'Batch 512 / microbatch 128',cfg:trialConfig(cfg,{batch:512,ub:128})},
  {name:'Batch 1024 / microbatch 256',cfg:trialConfig(cfg,{batch:1024,ub:256})},
  {name:'Flash Attention '+(base.launch.fa==='on'?'auto':'on'),cfg:trialConfig(cfg,{fa:base.launch.fa==='on'?'auto':'on'})}];
 if(extended)list.push({name:'Меньший microbatch',cfg:trialConfig(cfg,{batch:b,ub:Math.max(32,Math.min(b,Math.floor(u/2)))})},
  {name:'Batch 2048 / microbatch 512',cfg:trialConfig(cfg,{batch:2048,ub:512})},
  {name:'Потоки CPU '+Math.max(1,Math.ceil(threads/2)),cfg:trialConfig(cfg,{threads:Math.max(1,Math.ceil(threads/2))})},
  {name:'Потоки CPU '+threads,cfg:trialConfig(cfg,{threads})});
 if(memorySearch){for(const kv of ['q8_0','q4_0','f16'])list.push({name:'KV '+kv+' / '+kv,cfg:trialConfig(cfg,{kvK:kv,kvV:kv,fa:'on'})});if(cfg.backend!=='cpu'&&cfg.profile!=='cpu'){for(const layers of [999,Math.max(1,Math.floor(blocks*.75)),...(extended?[0]:[])])list.push({name:layers===999?'Все слои на GPU':'GPU-слои '+layers,cfg:trialConfig(cfg,{gpuLayers:layers})});}}
 for(const file of modelVariants){list.push({name:'GGUF '+path.basename(file),cfg:trialConfig(cfg,{model:file})});if(memorySearch){list.push({name:'GGUF / Q4 KV · '+path.basename(file),cfg:trialConfig(cfg,{model:file,kvK:'q4_0',kvV:'q4_0',fa:'on'})});if(cfg.backend!=='cpu'&&cfg.profile!=='cpu')list.push({name:'GGUF / частичная GPU · '+path.basename(file),cfg:trialConfig(cfg,{model:file,gpuLayers:Math.max(1,Math.floor(blocks*.75))})});}}
 if(!Array.isArray(customTrials)||customTrials.length>6)throw Error('Допустимо до шести своих вариантов.');for(const variant of customTrials){if(!variant||typeof variant.name!=='string'||!variant.changes||Object.keys(variant.changes).some(k=>!['batch','ub','fa','threads','kvK','kvV','gpuLayers','appendArgs','env'].includes(k)))throw Error('Проверьте свои варианты автоподбора.');list.push({name:variant.name.slice(0,100),cfg:trialConfig(cfg,variant.changes),custom:true});}
 const seen=new Set();return list.filter(c=>{const key=JSON.stringify([c.cfg.profile,c.cfg.launch,c.cfg.threads]);const identity=c.cfg.model+key;if(seen.has(identity))return false;seen.add(identity);c.changes=configDifferences(base,trialConfig(c.cfg));c.requiresReview=Boolean(c.custom||c.changes.model||c.changes.kvK||c.changes.kvV||c.changes.gpuLayers);return true;});
}
export function scoreTrial(t,goal){if(!t.ok||t.diagnostic||![t.generation,t.prefill,t.promptSeconds].every(Number.isFinite)||t.generation<=0||t.prefill<=0||t.promptSeconds<0)return -Infinity;return goal==='generation'?t.generation:goal==='prefill'?t.prefill:-(t.promptSeconds+128/t.generation);}
export function timingSample(response,expected,n=64){
 const t=response.timings;if(!t||response.truncated||t.predicted_n!==n||!Number.isFinite(t.prompt_n)||Math.abs(t.prompt_n-expected)>1||(t.cache_n??response.tokens_cached??0)>1||![t.predicted_per_second,t.prompt_per_second,t.prompt_ms].every(Number.isFinite)||t.predicted_per_second<=0||t.prompt_per_second<=0||t.prompt_ms<=0)throw Error('Замер неполный, использует кэш или содержит некорректные метрики.');return t;
}
async function freePort(){const s=net.createServer();await new Promise((r,j)=>{s.once('error',j);s.listen(0,'127.0.0.1',r);});const port=s.address().port;await new Promise(r=>s.close(r));return port;}
async function ordinaryResponse(request,cfg,signal){
  let check;
  try{const response=await request(cfg,'/v1/chat/completions',{messages:[{role:'user',content:'Write one short sentence about a local language model.'}],max_tokens:96,seed:1234,stream:false,chat_template_kwargs:{enable_thinking:false}});const message=response.choices?.[0]?.message;if(message&&[message.content,message.reasoning_content,message.reasoning].some(v=>typeof v==='string'&&v.trim()))check=response;}catch(e){if(signal?.aborted)throw e;}
  if(!check)check=await request(cfg,'/completion',{prompt:'Write a short sentence about a local language model.',n_predict:96,seed:1234,stream:false,cache_prompt:false});
  if((!check.choices&&!check.content?.trim())||check.truncated)throw Error('Выбранный вариант не дал текстового ответа.');
  return check;
}
export async function tune(cfg,{goal='balanced',extended=false,log=console.log,signal,memorySearch=true,qualityPolicy='preserve',modelVariants=[],customTrials=[],runtime={}}={}){
 if(!['balanced','generation','prefill'].includes(goal))throw Error('Неизвестная цель автоподбора.');
 if(!['preserve','allow-kv','allow-all'].includes(qualityPolicy))throw Error('Неизвестный режим точности.');
 const io={validateModelVariants,ggufIdentity,modelBytes,startServer,stopServer,serverRequest,configurationFingerprint,ownedState,saveJson,freePort,...runtime};
 const original=structuredClone(cfg),active=await io.ownedState(),restore=active?.launchSettings||original;
 if(active&&active.port!==cfg.port)throw Error('Выберите порт работающего сервера перед автоподбором.');
 modelVariants=await io.validateModelVariants(cfg.model,modelVariants);const identity=await io.ggufIdentity(cfg.model).catch(()=>({blocks:32}));
 const candidates=tuningCandidates(original,{extended,memorySearch,modelVariants,customTrials,blocks:identity.blocks});
 const key=await io.configurationFingerprint(cfg),directory=path.join(DATA,'autotune',new Date().toISOString().replace(/[:.]/g,'-'));
 await io.saveJson(path.join(directory,'before.json'),original);
 const port=await io.freePort(),trials=[];let current=null;
 const stop=async()=>{if(current){await io.stopServer(current.port);current=null;}};
 const start=async c=>{signal?.throwIfAborted();current=c;await io.startServer(c,c.profile,{}, {signal});};
 const request=(c,route,body)=>io.serverRequest(c,route,body,300000,signal);
 try{
  if(active)await io.stopServer(cfg.port);
  for(const candidate of [...candidates,{name:'Исходные параметры',cfg:original,recheck:true}]){
   signal?.throwIfAborted();const tested=trialConfig(candidate.cfg,{port,host:'127.0.0.1'}),trial={name:candidate.name,cfg:candidate.cfg,recheck:Boolean(candidate.recheck),custom:Boolean(candidate.custom),changes:candidate.changes||{},requiresReview:Boolean(candidate.requiresReview),ok:false};
   log(candidate.name+(candidate.recheck?' (повторная проверка)':'')+': загрузка модели…');
   try{
    trial.modelBytes=await io.modelBytes(candidate.cfg.model);log('GGUF '+(trial.modelBytes/1e9).toFixed(2)+' ГБ; KV '+tested.launch.kvK+'/'+tested.launch.kvV+'; лимит GPU-слоёв '+(tested.launch.gpuLayers??99));
    if(trial.requiresReview)log('Изменение точности / GGUF / своих параметров: '+JSON.stringify(trial.changes));
    await start(tested);
    const tokenized=await request(tested,'/tokenize',{content:'The quick brown fox jumps over the lazy dog. '.repeat(extended?240:80),add_special:true});
    const budget=Math.min(extended?2048:512,Math.max(32,(original.context||4096)-128));const tokens=tokenized.tokens.slice(0,budget);if(tokens.length<32)throw Error('Недостаточно токенов для замера.');
    const samples=[];
    for(let i=0;i<2;i++){
     signal?.throwIfAborted();try{await request(tested,'/slots/0?action=erase',{});}catch(e){if(signal?.aborted)throw e;}
     const response=await request(tested,'/completion',{prompt:tokens,id_slot:0,n_predict:64,ignore_eos:true,cache_prompt:false,temperature:0,seed:1234,stream:false});
     await io.saveJson(path.join(directory,'sample-'+trials.length+'-'+i+'.json'),response);
     samples.push(timingSample(response,tokens.length));
     log((i?'Прогретый':'Холодный')+': prefill '+samples[i].prompt_per_second.toFixed(1)+'; генерация '+samples[i].predicted_per_second.toFixed(1)+' ток/с');
    }
    const reply=await ordinaryResponse(request,tested,signal);trial.responseText=reply.content||reply.choices?.[0]?.message?.content||reply.choices?.[0]?.message?.reasoning_content||reply.choices?.[0]?.message?.reasoning||'';await io.saveJson(path.join(directory,'answer-'+trials.length+'.json'),reply);log('Вывод для сравнения: '+String(trial.responseText).slice(0,500));
    Object.assign(trial,{ok:true,generation:Math.min(...samples.map(t=>t.predicted_per_second)),prefill:Math.min(...samples.map(t=>t.prompt_per_second)),promptSeconds:Math.max(...samples.map(t=>t.prompt_ms/1000)),samples});
   }catch(e){if(signal?.aborted)throw e;trial.error=e.message;log('Не подходит: '+e.message);}finally{await stop();}
   trials.push(trial);await io.saveJson(path.join(directory,'results.json'),{goal,extended,key,original,trials});
  }
  const rechecked=trials.find(t=>t.recheck&&t.ok);
  const eligible=trials.filter(t=>canApplyTrial(t,qualityPolicy));
  const valid=eligible.filter(t=>(!rechecked||t!==trials[0])&&Number.isFinite(scoreTrial(t,goal))).sort((a,b)=>scoreTrial(b,goal)-scoreTrial(a,goal));
  if(!valid.length)throw Error('Ни один вариант не прошёл проверки.');
  const baseline=rechecked||trials[0],best=valid[0];
  // Avoid replacing a known working setup for a gain within normal measurement noise.
  const cost=t=>goal==='generation'?1/t.generation:goal==='prefill'?1/t.prefill:t.promptSeconds+128/t.generation;
  const winner=baseline.ok&&cost(best)>cost(baseline)*0.97?baseline:best;
  log('Выбран: '+winner.name+' · prefill '+winner.prefill.toFixed(1)+' · генерация '+winner.generation.toFixed(1)+' ток/с');
  const selected=structuredClone(winner.cfg);await start(trialConfig(selected,{port,host:'127.0.0.1'}));
  const check=await ordinaryResponse(request,current,signal);
  await io.saveJson(path.join(directory,'response-check.json'),check);await stop();
  const recommendations=trials.filter(t=>t.ok&&t.requiresReview&&t!==winner).sort((a,b)=>scoreTrial(b,goal)-scoreTrial(a,goal));
  if(recommendations.length)log('Дополнительные варианты с изменением точности: '+recommendations.map(t=>t.name).join('; '));
  const record={version:3,qualityPolicy,memorySearch,recommendations,key,goal,model:original.model,context:original.context,selectedAt:new Date().toISOString(),cfg:selected,profile:selected.profile,override:selected.launch||{},name:winner.name,results:directory,trials};
  await start(selected);await io.saveJson(path.join(DATA,'best-profile.json'),record);await io.saveJson(path.join(DATA,'profiles',key+'.json'),record);return record;
 }catch(error){
  await stop();if(active)try{await io.startServer(restore,restore.profile);}catch(e){error.message+=' Не удалось восстановить исходный сервер: '+e.message;}
  if(signal?.aborted)error.message='Автоподбор отменён. '+(error.message.includes('Не удалось восстановить')?error.message:active?'Исходный сервер восстановлен.':'Сервер оставлен выключенным.');
  throw error;
 }
}
