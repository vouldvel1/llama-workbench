import test from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import {mkdir,mkdtemp,writeFile,readFile,readdir,appendFile} from 'node:fs/promises';
import {createServer} from 'node:http';
import {spawn} from 'node:child_process';
const parent=path.resolve(process.env.TEST_WORK_DIR||'work');await mkdir(parent,{recursive:true});
const root=await mkdtemp(path.join(parent,'workbench-tests-'));
process.env.LLAMA_MANAGER_DATA=path.join(root,'data');process.env.LLAMA_LAUNCHERS=path.join(root,'launchers');
const {launchPlan,settings,saveSettings,saveJson,fingerprint,LAUNCHERS}=await import('../../llama-manager/lib.mjs');
const {validateConfig,clientConfig,saveClient,createWorkbench}=await import('../workbench.mjs');
const {releasePattern,archDependencies}=await import('../../llama-manager/install.mjs');
const base={server:process.execPath,model:path.join(root,'model.gguf'),context:16384,threads:12,port:18080,profile:'universal',backend:'cuda',modelDirs:[root],downloadDir:path.join(root,'models'),launch:{gpuLayers:40,parallel:2,batch:512,ub:64,fa:'on',kvK:'q8_0',kvV:'q4_0',extraArgs:['--device','CUDA0'],env:{CUDA_VISIBLE_DEVICES:'0'}}};
await writeFile(base.model,'GGUF');
test('custom launch values survive paths with spaces and independent K/V',()=>{
 const p=launchPlan({...base,model:'C:/models/my model & x.gguf'});const arg=k=>p.args[p.args.indexOf(k)+1];
 assert.equal(arg('-t'),'12');assert.equal(arg('-ngl'),'40');assert.equal(arg('-np'),'2');assert.equal(arg('-ctk'),'q8_0');assert.equal(arg('-ctv'),'q4_0');assert.equal(p.env.GGML_VK_SUBALLOCATION_BLOCK_SIZE,undefined);assert.equal(arg('--device'),'CUDA0');assert.equal(arg('-m'),'C:/models/my model & x.gguf');
 assert.equal(launchPlan({...base,backend:'cpu'}).args[5],'0');
});
test('invalid launch settings and duplicate core flags are rejected before launch',()=>{
 for(const launch of [{...base.launch,ub:1024},{...base.launch,extraArgs:['--port=9000']},{...base.launch,extraArgs:'--help'},{...base.launch,env:{PATH:'malicious'}},{...base.launch,fa:'bad'}])assert.throws(()=>launchPlan({...base,launch}));
 assert.throws(()=>validateConfig({...base,backend:'cuda',profile:'generation'},base));
 assert.throws(()=>launchPlan({...base,profile:'bogus'}));
});
test('CUDA release never selects runtime-only archive; Intel dependencies avoid Radeon',()=>{
 const p=releasePattern('upstream','win32','x64','cuda');assert.ok(p.test('llama-b12644-bin-win-cuda-12.4-x64.zip'));assert.ok(!p.test('cudart-llama-bin-win-cuda-12.4-x64.zip'));
 assert.ok(releasePattern('upstream','win32','x64','cpu').test('llama-b123-bin-win-avx2-x64.zip'));
 assert.ok(archDependencies('vulkan','intel').includes('vulkan-intel'));assert.ok(!archDependencies('vulkan','intel').includes('vulkan-radeon'));assert.ok(archDependencies('cuda').includes('cuda'));assert.ok(!archDependencies('cpu').includes('vulkan-radeon'));
});
test('client configs use version-specific providers and explicit local Hermes context',()=>{
 assert.ok(clientConfig({client:'opencode2'}).value.providers.local);
 assert.ok(clientConfig({client:'opencode1'}).value.provider.local);
 const h=clientConfig({client:'hermes',context:32768});assert.equal(h.value.model.context_length,32768);assert.equal(h.value.model.provider,'custom');assert.equal(h.value.auxiliary.compression.provider,'main');
 assert.throws(()=>clientConfig({context:4096,output:4096}));assert.throws(()=>clientConfig({baseURL:'file:///etc/passwd'}));
});
test('saving a client config preserves unrelated providers and creates backup; JSONC is not overwritten',async()=>{
 const directory=path.join(root,'client');await mkdir(directory);const file=path.join(directory,'opencode.json');await writeFile(file,JSON.stringify({theme:'dark',providers:{other:{name:'Existing'}}}));
 await saveClient({client:'opencode2',directory});const saved=JSON.parse(await readFile(file,'utf8'));assert.equal(saved.theme,'dark');assert.ok(saved.providers.other);assert.ok(saved.providers.local);assert.ok((await readdir(directory)).some(f=>f.includes('.backup-')));
 const original='// comment\n{}';await writeFile(file,original);await assert.rejects(saveClient({client:'opencode2',directory}),/JSONC/);assert.equal(await readFile(file,'utf8'),original);
});
test('profile CRUD, validation and log changes are exposed by workbench',async()=>{
 await saveSettings(base);const wb=createWorkbench();const created=await wb.post('profile-save',{name:'NVIDIA test',cfg:base});assert.equal((await wb.get('state')).profiles[0].id,created.id);
 await wb.post('profile-save',{id:created.id,name:'Edited',cfg:{...base,context:32768}});assert.equal((await wb.get('state')).profiles.length,1);assert.equal((await wb.get('state')).profiles[0].cfg.context,32768);
 await wb.post('profile-delete',{id:created.id});assert.equal((await wb.get('state')).profiles.length,0);
 const log=path.join(root,'live.log');await writeFile(log,'first\n');await saveJson(path.join(LAUNCHERS,'server-state.json'),{stderr:log});assert.equal((await wb.get('logs')).text,'first\n');await appendFile(log,'second\n');assert.match((await wb.get('logs')).text,/second/);
});
test('stop refuses active request; explicit interrupt stops only the owned test process and updates state',async()=>{
 const fixture=createServer((req,res)=>{res.setHeader('content-type','application/json');res.end(req.url==='/slots'?'[{"is_processing":true}]':'{}');});await new Promise(r=>fixture.listen(0,'127.0.0.1',r));
 const port=fixture.address().port;await saveSettings({...base,port});const child=spawn(process.execPath,['-e','setInterval(()=>{},1000)'],{windowsHide:true,stdio:'ignore'});await new Promise((r,j)=>{child.once('spawn',r);child.once('error',j);});
 try{
 const fp=await fingerprint(child.pid);assert.ok(fp);await saveJson(path.join(LAUNCHERS,'server-state.json'),{process_id:child.pid,fingerprint:fp,port,stderr:path.join(root,'live.log')});const wb=createWorkbench();assert.equal((await wb.get('state')).running,true);
 async function done(){for(let i=0;i<150;i++){const state=await wb.get('state');if(state.jobs[0]?.status!=='running')return state;await new Promise(r=>setTimeout(r,50));}throw Error('timeout');}
 await assert.rejects(wb.post('stop',{}),error=>error.code==='CONFIRM_INTERRUPT'&&error.details.status==='busy');let result=await wb.get('state');assert.ok(result.running);assert.equal(result.jobs.length,0);
 await wb.post('stop',{interrupt:true});result=await done();assert.equal(result.jobs[0].status,'done');assert.equal(result.running,false);
 }finally{try{child.kill();}catch{}await new Promise(r=>fixture.close(r));}
});

test('download cancellation retains partial GGUF and does not block server jobs',async()=>{
 await saveSettings(base);
 const stream=createServer((req,res)=>{res.writeHead(200,{'content-length':'100000'});res.write('GGUF'+ 'x'.repeat(1000));const timer=setInterval(()=>res.write('x'.repeat(100)),100);res.on('close',()=>clearInterval(timer));});await new Promise(r=>stream.listen(0,'127.0.0.1',r));
 const original=globalThis.fetch;
 globalThis.fetch=(url,options)=>String(url).startsWith('https://huggingface.co/api/models/test/model')?Promise.resolve(new Response(JSON.stringify({sha:'test',siblings:[{rfilename:'tiny.gguf',size:100000}]}),{status:200})):String(url).startsWith('https://huggingface.co/test/model/resolve/')?original(`http://127.0.0.1:${stream.address().port}`,options):original(url,options);
 try{
  const wb=createWorkbench();const task=await wb.post('download',{repo:'test/model',file:'tiny.gguf'});
  for(let i=0;i<50;i++){const state=await wb.get('state');if(state.jobs[0]?.progress?.received>0)break;await new Promise(r=>setTimeout(r,50));}
  assert.equal(wb.busy(),false);assert.equal((await wb.post('download-connections',{id:task.job,connections:16})).connections,16);assert.equal((await wb.get('state')).jobs[0].connectionLimit,16);await assert.rejects(wb.post('download-connections',{id:task.job,connections:17}),/1 до 16/);await assert.rejects(wb.post('download-connections',{id:task.job+999,connections:8}),/не найдена/);await wb.post('cancel',{id:task.job});
  let state;for(let i=0;i<50;i++){state=await wb.get('state');if(state.jobs[0].status!=='running')break;await new Promise(r=>setTimeout(r,50));}
  assert.equal(state.jobs[0].status,'error');assert.ok((await readdir(path.join(base.downloadDir,'test--model'))).includes('tiny.gguf.part'));
 }finally{globalThis.fetch=original;await new Promise(r=>stream.close(r));}
});

test('exact arguments allow changing and removing generated flags without hidden defaults',()=>{
 const args=['-m','C:/models/other & model.gguf','--port','9191','--host','0.0.0.0','--temp','0.25','--no-warmup'];
 const cfg={...base,launch:{...base.launch,argsOverride:args}};const p=launchPlan(cfg);
 assert.deepEqual(p.args,args);assert.equal(p.port,9191);assert.equal(p.connectHost,'127.0.0.1');assert.ok(!p.args.includes('--metrics'));assert.ok(!p.args.includes('--slots'));assert.ok(!p.args.includes('-ngl'));
 const validated=validateConfig(cfg,base);assert.equal(validated.port,9191);
 assert.deepEqual(launchPlan({...cfg,launch:{argsOverride:[]}}).args,[]);
 assert.throws(()=>launchPlan({...cfg,launch:{argsOverride:['--port','bad']}}));
 assert.throws(()=>launchPlan({...cfg,launch:{argsOverride:'--help'}}));
});
