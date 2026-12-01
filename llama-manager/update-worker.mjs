// Copied to the data folder before launch: this process survives replacement of program files.
import path from 'node:path';
import {readFile,writeFile,rename,unlink,open} from 'node:fs/promises';
import {spawn} from 'node:child_process';
import {createHash} from 'node:crypto';
import {pipeline} from 'node:stream/promises';
import {Readable} from 'node:stream';
const request=JSON.parse(await readFile(process.argv[2],'utf8'));
const {id,home,data,node,release,installer,directory}=request;
const lock=path.join(data,'update-lock.json'),file=path.join(data,'update-state.json');
let state={id,status:'running',version:release.latest,startedAt:Date.now(),log:path.join(data,'update.log')};
async function save(patch){state={...state,...patch};const tmp=file+'.'+id;await writeFile(tmp,JSON.stringify(state,null,2));await rename(tmp,file);}
async function download(url,destination,max){
 const response=await fetch(url,{signal:AbortSignal.timeout(600000)});if(!response.ok)throw Error('Скачивание: HTTP '+response.status);
 let received=0;const handle=await open(destination,'w');
 try{await pipeline(Readable.fromWeb(response.body),async function*(source){for await(const chunk of source){received+=chunk.length;if(received>max)throw Error('Файл превышает допустимый размер.');yield chunk;}},handle.createWriteStream());}finally{await handle.close();}
}
async function run(command,args){const child=spawn(command,args,{cwd:home,windowsHide:true,stdio:'inherit',env:{...process.env,LLAMA_MANAGER_DATA:data}});await new Promise((resolve,reject)=>{child.once('error',reject);child.once('exit',code=>code===0?resolve():reject(Error('Установщик завершился с кодом '+code+'. Журнал: '+state.log)));});}
async function restorePanel(){
 if(!request.restartPanel)return;
 const port=request.monitorPort;
 try{const r=await fetch(`http://127.0.0.1:${port}/api/workbench/state`,{signal:AbortSignal.timeout(1500)});if(r.ok&&(await r.json()).home===home)return;}catch{}
 const log=await open(path.join(data,'monitor.log'),'a');
 try{const child=spawn(node,[path.join(home,'llama-monitor/server.mjs'),'--server',`http://127.0.0.1:${request.modelPort}`,'--port',String(port),'--data-dir',request.monitorData||path.join(home,'llama-monitor','data')],{cwd:home,env:{...process.env,LLAMA_MANAGER_DATA:data},detached:true,windowsHide:true,stdio:['ignore',log.fd,log.fd]});await new Promise((resolve,reject)=>{child.once('spawn',resolve);child.once('error',reject);});child.unref();}finally{await log.close();}
 for(let i=0;i<80;i++){try{const r=await fetch(`http://127.0.0.1:${port}/api/workbench/state`,{signal:AbortSignal.timeout(500)});if(r.ok&&(await r.json()).home===home)return;}catch{}await new Promise(resolve=>setTimeout(resolve,200));}throw Error('Обновление файлов завершено, но сайт не запустился. Откройте его из терминала.');
}
try{
 const owner=JSON.parse(await readFile(lock,'utf8'));if(owner.id!==id)throw Error('Операция обновления изменилась.');
 await writeFile(lock+'.'+id,JSON.stringify({id,pid:process.pid}));await rename(lock+'.'+id,lock);
 await save({stage:'Скачивание '+release.asset.name});
 const archive=path.join(directory,release.asset.name),sums=path.join(directory,'SHA256SUMS');
 await download(release.checksumURL,sums,65536);await download(release.asset.url,archive,Math.max(release.asset.size||0,1024*1024*100));
 const expected=(await readFile(sums,'utf8')).split(/\r?\n/).map(line=>line.trim().split(/\s+/)).find(parts=>parts[1]===release.asset.name)?.[0];
 const actual=createHash('sha256').update(await readFile(archive)).digest('hex');if(!/^[a-f0-9]{64}$/i.test(expected||'')||actual!==expected.toLowerCase())throw Error('Контрольная сумма архива не совпала. Файлы программы не изменены.');
 await save({stage:'Резервная копия и установка. Сайт временно отключится'});
 if(process.platform==='win32')await run('powershell.exe',['-NoProfile','-ExecutionPolicy','Bypass','-File',path.join(directory,installer),'-InstallDir',home,'-ArchivePath',archive,'-ChecksumPath',sums,'-NoLaunch','-NoPath']);
 else await run('bash',[path.join(directory,installer),'--dir',home,'--archive',archive,'--checksum',sums,'--no-launch','--no-path']);
 const installed=JSON.parse(await readFile(path.join(home,'package.json'),'utf8'));if(installed.version!==release.latest)throw Error('Установленная версия не совпала с выбранным выпуском.');
 await restorePanel();await save({status:'done',stage:'Обновление установлено',endedAt:Date.now()});
}catch(error){console.error(error);try{await restorePanel();}catch(e){console.error(e);}await save({status:'error',stage:'Не удалось обновить',error:error.message,endedAt:Date.now()});process.exitCode=1;}
finally{try{if(JSON.parse(await readFile(lock,'utf8')).id===id)await unlink(lock);}catch{}}
