import {createServer} from 'node:http';
import test,{before} from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import {readFile,writeFile,mkdir,mkdtemp,readdir} from 'node:fs/promises';
import {spawnSync,spawn} from 'node:child_process';
import {createHash} from 'node:crypto';
import {buildRelease,releaseFiles} from '../scripts/build-release.mjs';
const root=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'..');
const scratchParent=path.join(root,'work');await mkdir(scratchParent,{recursive:true});
const scratch=await mkdtemp(path.join(scratchParent,'distribution-'));
const archive=path.join(root,'release',process.platform==='win32'?'llama-workbench.zip':'llama-workbench.tar.gz'),checksums=path.join(root,'release','SHA256SUMS');
before(async()=>{await buildRelease();});
function install(destination,sums=checksums){
 const command=process.platform==='win32'?'powershell.exe':'bash';
 const args=process.platform==='win32'?['-NoProfile','-ExecutionPolicy','Bypass','-File',path.join(root,'install.ps1'),'-ArchivePath',archive,'-ChecksumPath',sums,'-InstallDir',destination,'-NoLaunch','-NoPath']:[path.join(root,'install.sh'),'--archive',archive,'--checksum',sums,'--dir',destination,'--no-launch','--no-path'];
 return spawnSync(command,args,{encoding:'utf8',windowsHide:true,timeout:90000});
}
function success(result){assert.equal(result.status,0,result.stdout+'\n'+result.stderr);}
test('release contains launchers and installers but excludes models, local settings and logs',async()=>{const files=await releaseFiles();for(const file of ['install.ps1','install.sh','Register-Command.ps1','register-command.sh','bin/llama-workbench','bin/llama-workbench.cmd','README.md'])assert.ok(files.includes(file),file);assert.ok(!files.some(f=>/(?:^|\/)data\/|\.gguf$|\.log$|server-state\.json$|^\.git\//.test(f)));});
test('release checksums describe exactly the generated ZIP and TAR files',async()=>{const sums=await readFile(checksums,'utf8');for(const name of ['llama-workbench.zip','llama-workbench.tar.gz'])assert.ok(sums.includes(createHash('sha256').update(await readFile(path.join(root,'release',name))).digest('hex')+'  '+name));});
test('installer supports a destination containing spaces and a relocated app home',async()=>{const destination=path.join(scratch,'fresh app with spaces');success(install(destination));const pkg=JSON.parse(await readFile(path.join(destination,'package.json'),'utf8'));assert.equal(pkg.name,'llama-workbench');assert.ok((await readFile(path.join(destination,'README.md'),'utf8')).includes('llama-workbench web'));const result=spawnSync(process.execPath,[path.join(destination,'llama-manager/manager.mjs'),'--help'],{cwd:scratch,encoding:'utf8',timeout:15000});success(result);assert.match(result.stdout,/--console/);});
test('an update preserves model files and settings and backs up replaced program files',async()=>{const destination=path.join(scratch,'update');success(install(destination));await mkdir(path.join(destination,'llama-manager/data'),{recursive:true});await mkdir(path.join(destination,'models'));await writeFile(path.join(destination,'llama-manager/data/kept.json'),'keep config');await writeFile(path.join(destination,'models/kept.gguf'),'keep model');await writeFile(path.join(destination,'README.txt'),'local edited manual');success(install(destination));assert.equal(await readFile(path.join(destination,'llama-manager/data/kept.json'),'utf8'),'keep config');assert.equal(await readFile(path.join(destination,'models/kept.gguf'),'utf8'),'keep model');const backups=await readdir(path.join(destination,'.backups'));assert.ok(backups.length);let found=false;for(const name of backups){const original=await readFile(path.join(destination,'.backups',name,'README.txt'),'utf8').catch(()=>null);if(original==='local edited manual')found=true;}assert.ok(found,'previous program files are recoverable');});
test('a checksum mismatch is rejected before writing the installation folder',async()=>{const bad=path.join(scratch,'bad-sums.txt');await writeFile(bad,'0'.repeat(64)+'  '+path.basename(archive)+'\n');const destination=path.join(scratch,'must not exist');const result=install(destination,bad);assert.notEqual(result.status,0);assert.match(result.stdout+result.stderr,/Checksum mismatch/);assert.equal(await readdir(destination).catch(()=>null),null);});
test('installer refuses to overwrite an unrelated nonempty folder',async()=>{const destination=path.join(scratch,'other project');await mkdir(destination);await writeFile(path.join(destination,'keep.txt'),'unrelated project');const result=install(destination);assert.notEqual(result.status,0);assert.equal(await readFile(path.join(destination,'keep.txt'),'utf8'),'unrelated project');assert.deepEqual(await readdir(destination),['keep.txt']);});

async function childNode(args,env={}){const child=spawn(process.execPath,args,{env:{...process.env,...env},windowsHide:true});let output='';child.stdout.on('data',b=>output+=b);child.stderr.on('data',b=>output+=b);const code=await new Promise((resolve,reject)=>{child.once('error',reject);child.once('exit',resolve);});assert.equal(code,0,output);return output;}
test('background updater preserves data, restarts only the panel and keeps the model endpoint alive',async()=>{
 const destination=path.join(scratch,'background update');success(install(destination));
 const data=path.join(destination,'llama-manager/data'),stage=path.join(data,'updates','fixture');await mkdir(stage,{recursive:true});
 const model=createServer((req,res)=>{res.setHeader('content-type','application/json');res.end(req.url==='/slots'?'[]':'{}');});await new Promise(r=>model.listen(0,'127.0.0.1',r));
 const reserved=createServer();await new Promise(r=>reserved.listen(0,'127.0.0.1',r));const port=reserved.address().port;await new Promise(r=>reserved.close(r));
 const env={LLAMA_MANAGER_DATA:data,LLAMA_LAUNCHERS:path.join(destination,'llama-launchers')};
 const pkg=JSON.parse(await readFile(path.join(destination,'package.json'),'utf8')),version=pkg.version;await writeFile(path.join(destination,'package.json'),JSON.stringify({...pkg,version:'0.0.1'}));
 const config={port:model.address().port,monitorPort:port,server:'',model:'',modelDirs:[]};await writeFile(path.join(data,'settings.json'),JSON.stringify(config));
 await writeFile(path.join(data,'custom-profiles.json'),'keep profiles');await mkdir(path.join(destination,'models'));await writeFile(path.join(destination,'models','keep.gguf'),'keep model');
 const serving=createServer(async(req,res)=>{if(req.url==='/bad-sums'){res.end('0'.repeat(64)+'  '+path.basename(archive));return;}res.end(await readFile(req.url==='/SHA256SUMS'?checksums:archive));});await new Promise(r=>serving.listen(0,'127.0.0.1',r));
 const base='http://127.0.0.1:'+serving.address().port;
 const request={id:'fixture',home:destination,data,node:process.execPath,installer:process.platform==='win32'?'install.ps1':'install.sh',directory:stage,restartPanel:true,monitorPort:port,modelPort:model.address().port,monitorData:path.join(data,'monitor'),release:{latest:version,asset:{name:path.basename(archive),url:base+'/archive'},checksumURL:base+'/SHA256SUMS'}};
 try{
  const module=pathToFileURL(path.join(destination,'llama-manager/panel.mjs')).href;
  await childNode(['--input-type=module','-e',`const {startPanel}=await import(${JSON.stringify(module)});await startPanel(${JSON.stringify(config)});`],env);
  const first=await fetch('http://127.0.0.1:'+port+'/api/workbench/state').then(r=>r.json());
  await writeFile(path.join(data,'update-lock.json'),JSON.stringify({id:'fixture',pid:process.pid}));await writeFile(path.join(stage,'request.json'),JSON.stringify(request));
  await readFile(path.join(root,'llama-manager/update-worker.mjs')).then(bytes=>writeFile(path.join(stage,'worker.mjs'),bytes));await readFile(path.join(root,request.installer)).then(bytes=>writeFile(path.join(stage,request.installer),bytes));
  await childNode([path.join(stage,'worker.mjs'),path.join(stage,'request.json')],env);
  const state=JSON.parse(await readFile(path.join(data,'update-state.json'),'utf8'));assert.equal(state.status,'done',state.error);assert.equal(JSON.parse(await readFile(path.join(destination,'package.json'),'utf8')).version,version);
  assert.equal(await readFile(path.join(data,'custom-profiles.json'),'utf8'),'keep profiles');assert.equal(await readFile(path.join(destination,'models/keep.gguf'),'utf8'),'keep model');assert.deepEqual(JSON.parse(await readFile(path.join(data,'settings.json'),'utf8')),config);
  assert.ok((await fetch('http://127.0.0.1:'+model.address().port+'/health')).ok);assert.equal((await fetch('http://127.0.0.1:'+port+'/api/workbench/state').then(r=>r.json())).home,first.home);assert.ok((await readdir(path.join(destination,'.backups'))).length);
  const beforeFailure=(await readdir(path.join(destination,'.backups'))).length;
  request.id='bad-checksum';request.release.checksumURL=base+'/bad-sums';await writeFile(path.join(data,'update-lock.json'),JSON.stringify({id:request.id,pid:process.pid}));await writeFile(path.join(stage,'request.json'),JSON.stringify(request));
  await assert.rejects(childNode([path.join(stage,'worker.mjs'),path.join(stage,'request.json')],env));
  const failed=JSON.parse(await readFile(path.join(data,'update-state.json'),'utf8'));assert.equal(failed.status,'error');assert.match(failed.error,/сумма/);assert.equal((await readdir(path.join(destination,'.backups'))).length,beforeFailure);assert.ok((await fetch('http://127.0.0.1:'+model.address().port+'/health')).ok);
 }finally{await childNode([path.join(destination,'llama-manager/manager.mjs'),'--stop-site'],env);await new Promise(r=>serving.close(r));await new Promise(r=>model.close(r));}
});
