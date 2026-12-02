import test from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import {mkdir,mkdtemp,readFile,writeFile} from 'node:fs/promises';
const parent=path.resolve(process.env.TEST_WORK_DIR||'work');await mkdir(parent,{recursive:true});
const root=await mkdtemp(path.join(parent,'profile-setup-tests-'));
process.env.LLAMA_MANAGER_DATA=path.join(root,'data');process.env.LLAMA_LAUNCHERS=path.join(root,'launchers');
const {settings,saveSettings,readJson,DATA}=await import('../../llama-manager/lib.mjs');
const {Profiles,profileValues,launchSignature}=await import('../profiles.mjs');
const {Setup,recommendedInstall,inspectTool}=await import('../setup.mjs');
const {validateConfig}=await import('../workbench.mjs');
const base={server:process.execPath,model:path.join(root,'Bonsai.gguf'),modelDirs:[root],downloadDir:root,context:32768,threads:12,port:8080,backend:'auto',profile:'generation',installDir:path.join(root,'installed'),opencode:'existing-client',launch:{argsOverride:['-m',path.join(root,'Bonsai.gguf'),'-c','32768','-t','12','-fa','on','-ctk','q4_0','-ctv','q4_0','--host','0.0.0.0','--port','8080'],argRows:[{key:'--metrics',value:'',enabled:false}],env:{GGML_VK_ENABLE_MEMORY_PRIORITY:'1'}}};
await writeFile(base.model,'GGUF');
const hardware=async()=>({gpus:[{name:'AMD Radeon RX 5700 XT'}]});

test('current launch migrates once with exact arguments and a recoverable settings backup',async()=>{
 await saveSettings(base);const before=await settings();const profiles=new Profiles(validateConfig);await profiles.initialise();const once=await profiles.list();assert.equal(once.length,1);assert.equal(once[0].name,'Текущий рабочий запуск');assert.deepEqual(once[0].cfg.launch,before.launch);assert.equal((await settings()).selectedProfileId,once[0].id);assert.deepEqual(await readJson(path.join(DATA,'before-profile-system.json')),before);await profiles.initialise();assert.deepEqual(await profiles.list(),once);
});
test('profiles keep launch fields separate from installation and client paths',()=>{
 const value=profileValues(base);assert.equal(value.opencode,undefined);assert.equal(value.installDir,undefined);assert.equal(value.modelDirs,undefined);value.launch.argsOverride.push('--help');assert.notDeepEqual(value.launch,base.launch);
});
test('save, select and undo preserve independent profiles without launching a process',async()=>{
 const profiles=new Profiles(validateConfig);const original=(await profiles.list())[0];const copy=await profiles.save({name:'32K copy',cfg:base,select:true},await settings());
 assert.notEqual(copy.id,original.id);const changed={...base,launch:{...base.launch,argsOverride:base.launch.argsOverride.map(x=>x==='32768'?'16384':x)}};
 const edited=await profiles.save({id:copy.id,name:copy.name,cfg:changed,select:true,expectedUpdatedAt:copy.updatedAt});assert.equal((await profiles.list()).length,2);assert.notEqual(launchSignature(await settings()),launchSignature(original.cfg));
 await assert.rejects(profiles.save({id:copy.id,name:'stale',cfg:base,expectedUpdatedAt:copy.updatedAt}),/другой вкладке/);
 await profiles.undo(copy.id);assert.equal(launchSignature(await settings()),launchSignature(base));assert.equal((await settings()).opencode,base.opencode);
 await profiles.select(original.id);assert.equal((await settings()).selectedProfileId,original.id);await profiles.remove(copy.id);assert.equal((await profiles.list()).length,1);assert.ok(edited.updatedAt>copy.updatedAt);
});
test('concurrent profile creation keeps both records and invalid names never persist',async()=>{
 const profiles=new Profiles(validateConfig);const before=(await profiles.list()).length;await Promise.all(['One','Two'].map(name=>profiles.save({name,cfg:base},base)));assert.equal((await profiles.list()).length,before+2);await assert.rejects(profiles.save({name:' ',cfg:base},base));assert.equal((await profiles.list()).length,before+2);
});
test('selecting a profile makes settings reflect its launch values',async()=>{
  const profiles=new Profiles(validateConfig);
  const p1=await profiles.save({name:'Short',cfg:{...base,context:16384,launch:{...base.launch,argsOverride:base.launch.argsOverride.map(v=>v==='32768'?'16384':v)}}},await settings());
  const p2=await profiles.save({name:'Long',cfg:{...base,context:32768}},await settings());
  await profiles.select(p2.id);
  const s=await settings();assert.equal(s.selectedProfileId,p2.id);assert.equal(s.context,32768);
  await profiles.select(p1.id);assert.equal((await settings()).context,16384);assert.equal((await settings()).selectedProfileId,p1.id);
});
test('hardware recommendations cover NVIDIA, AMD, Intel and CPU and choose Prism for Bonsai',()=>{
 for(const [name,backend]of [['NVIDIA RTX 4090','cuda'],['AMD Radeon RX 5700 XT','vulkan'],['Intel Arc','vulkan']])assert.equal(recommendedInstall({gpus:[{name}]},base).backend,backend);
 assert.equal(recommendedInstall({gpus:[]},base).backend,'cpu');assert.equal(recommendedInstall({gpus:[]},base).source,'prism');assert.equal(recommendedInstall({gpus:[]},{model:'Qwen.gguf'}).source,'upstream');
});
test('registration checks executable and does not change the selected server or profile',async()=>{
 const setup=new Setup(hardware),before=await settings();assert.equal((await inspectTool(process.execPath)).status,'ready');assert.equal((await inspectTool(path.join(root,'absent.exe'))).status,'missing');await assert.rejects(setup.imported({target:'llama',file:path.join(root,'absent.exe')}));
 const entry=await setup.register({target:'llama',executable:process.execPath,backend:'vulkan',source:'existing'});assert.deepEqual(await settings(),before);
 const draft=await setup.draft(entry.id);assert.equal(draft.cfg.selectedProfileId,null);assert.deepEqual(draft.cfg.launch,before.launch);assert.equal(draft.cfg.backend,'vulkan');assert.deepEqual(await settings(),before);
});
test('switching from an automatic AMD setup to CUDA clears incompatible Vulkan overrides in the draft only',async()=>{
 const setup=new Setup(hardware),before=await settings();const entry=await setup.register({target:'llama',executable:process.execPath,backend:'cuda',source:'existing'});const draft=await setup.draft(entry.id);assert.equal(draft.cfg.backend,'cuda');assert.equal(draft.cfg.profile,'universal');assert.deepEqual(draft.cfg.launch.env,{});assert.equal(draft.cfg.launch.argsOverride,undefined);assert.equal(draft.cfg.launch.argRows,undefined);assert.equal(draft.cfg.context,before.context);assert.deepEqual(await settings(),before);
});
test('installation preview pins the selected release and asset without downloading binaries',async()=>{
 if(process.platform!=='win32')return;
 const setup=new Setup(hardware),originalFetch=globalThis.fetch,requests=[];
 const release={tag_name:'test-version',assets:[{name:'llama-test-bin-win-vulkan-x64.zip',size:1234,browser_download_url:'https://example.test/never-download.zip'}]};
 globalThis.fetch=async url=>{requests.push(String(url));assert.match(String(url),/^https:\/\/api.github.com\/repos\/PrismML-Eng\/llama.cpp\/releases\/latest$/);return new Response(JSON.stringify(release));};
 try{const before=await settings();const plan=await setup.prepare({target:'llama',backend:'auto',source:'auto'});assert.equal(plan.version,'test-version');assert.equal(plan.totalBytes,1234);assert.equal(plan.backend,'vulkan');assert.deepEqual(setup.plan(plan.id).release,release);assert.equal(plan.release,undefined);assert.equal(requests.length,1);assert.deepEqual(await settings(),before);setup.plan(plan.id).createdAt=0;assert.throws(()=>setup.plan(plan.id),/устарел/);}finally{globalThis.fetch=originalFetch;}
});

test('exact commands synchronize profile fields and repair stale row metadata without losing disabled flags',async()=>{const {synchronizeLaunch}=await import('../../llama-manager/launch-config.mjs');const cfg={...base,context:4096,launch:{argsOverride:['-m','other.gguf','--ctx-size=16384','-ngl','99','-ctk','q8_0'],argRows:[{key:'-m',value:'old.gguf',enabled:true},{key:'--metrics',value:'',enabled:false}]}};const normalized=synchronizeLaunch(cfg);assert.equal(normalized.model,'other.gguf');assert.equal(normalized.context,16384);assert.equal(normalized.launch.kvK,'q8_0');assert.equal(normalized.launch.gpuLayers,99);assert.equal(normalized.launch.argRows[0].value,'other.gguf');assert.ok(normalized.launch.argRows.some(r=>r.key==='--metrics'&&!r.enabled));assert.equal(cfg.model,base.model);});
test('saving the selected profile updates its next launch and keeps portable paths on disk',async()=>{const profiles=new Profiles(validateConfig);const p=await profiles.save({name:'Selected edit',cfg:base,select:true},await settings());const cfg={...p.cfg,threads:6,launch:{...p.cfg.launch,argsOverride:p.cfg.launch.argsOverride.map((v,i,a)=>a[i-1]==='-t'?'6':v)}};await profiles.save({id:p.id,name:p.name,cfg},await settings());assert.equal((await settings()).threads,6);const disk=await readJson(profiles.file);assert.ok(disk.find(x=>x.id===p.id).cfg.model.startsWith('$WORKBENCH_HOME/'));});
