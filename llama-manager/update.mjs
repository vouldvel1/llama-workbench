import path from 'node:path';
import {readFile,mkdir,open,copyFile,unlink,stat} from 'node:fs/promises';
import {spawn} from 'node:child_process';
import {randomUUID} from 'node:crypto';
import {APP_HOME,DATA,readJson,saveJson,settings} from './lib.mjs';
import {panelState} from './panel.mjs';
export const repository='vouldvel1/llama-workbench';
const lockFile=path.join(DATA,'update-lock.json'),stateFile=path.join(DATA,'update-state.json');
let cached;
export function newerVersion(next,current){
 const parse=v=>/^v?(\d+)\.(\d+)\.(\d+)$/.exec(v)?.slice(1).map(Number);
 const a=parse(next),b=parse(current);if(!a||!b)return false;
 for(let i=0;i<3;i++){if(a[i]!==b[i])return a[i]>b[i];}return false;
}
export function releaseUpdate(release,current,platform=process.platform){
 if(!/^v\d+\.\d+\.\d+$/.test(release.tag_name)||release.draft||release.prerelease)throw Error('Нет стабильного выпуска для обновления.');
 const name=platform==='win32'?'llama-workbench.zip':'llama-workbench.tar.gz';
 const asset=release.assets?.find(a=>a.name===name),sums=release.assets?.find(a=>a.name==='SHA256SUMS');
 const base=`https://github.com/${repository}/releases/download/${release.tag_name}/`;
 if(!asset||!sums||asset.browser_download_url!==base+name||sums.browser_download_url!==base+'SHA256SUMS')throw Error('В выпуске отсутствуют архив или контрольные суммы.');
 return {current,latest:release.tag_name.slice(1),available:newerVersion(release.tag_name,current),url:`https://github.com/${repository}/releases/tag/${release.tag_name}`,notes:String(release.body||'').slice(0,12000),asset:{name,url:asset.browser_download_url,size:asset.size},checksumURL:sums.browser_download_url};
}
export async function checkUpdate(refresh=false){
 const {version}=JSON.parse(await readFile(path.join(APP_HOME,'package.json'),'utf8'));
 if(!refresh&&cached&&cached.current===version&&Date.now()-cached.checkedAt<300000)return cached;
 const response=await fetch(`https://api.github.com/repos/${repository}/releases/latest`,{headers:{'User-Agent':'llama-workbench','Cache-Control':'no-cache'},signal:AbortSignal.timeout(30000)});
 if(!response.ok)throw Error('Проверка обновлений: GitHub HTTP '+response.status+'. Повторите позже.');
 cached={...releaseUpdate(await response.json(),version),checkedAt:Date.now()};return cached;
}
export async function updateState(){const state=await readJson(stateFile)||{status:'idle'};if(state.status==='running'&&!await isUpdating())return {...state,status:'error',error:'Обновление прервалось. Проверьте update.log и повторите проверку.'};return state;}
export async function isUpdating(){const lock=await readJson(lockFile);if(!lock?.pid)return false;try{process.kill(lock.pid,0);return true;}catch(error){if(error.code==='EPERM')return true;return false;}}
export async function startUpdate(expectedVersion){
 if(await isUpdating())throw Error('Обновление уже выполняется.');
 const release=await checkUpdate(true);
 if(!release.available)throw Error('Установлена последняя стабильная версия.');
 if(expectedVersion!==release.latest)throw Error('Выпуск изменился. Проверьте обновления ещё раз.');
 // A release installation must not overwrite a developer checkout.
 try{await stat(path.join(APP_HOME,'.git'));throw Error('Это Git-копия проекта. Обновляйте её через git pull; встроенное обновление доступно в установленной версии.');}catch(error){if(error.code!=='ENOENT')throw error;}
 await mkdir(DATA,{recursive:true});
 const old=await readJson(lockFile);if(old&&!await isUpdating())await unlink(lockFile).catch(()=>{});
 const handle=await open(lockFile,'wx');const id=randomUUID();
 try{
  await handle.writeFile(JSON.stringify({id,pid:process.pid}));await handle.close();
  const cfg=await settings(),panel=await panelState();
  const directory=path.join(DATA,'updates',id);await mkdir(directory,{recursive:true});
  await copyFile(path.join(APP_HOME,'llama-manager/update-worker.mjs'),path.join(directory,'worker.mjs'));
  const installer=process.platform==='win32'?'install.ps1':'install.sh';await copyFile(path.join(APP_HOME,installer),path.join(directory,installer));
  await saveJson(path.join(directory,'request.json'),{id,home:APP_HOME,data:DATA,node:process.execPath,release,installer,directory,restartPanel:Boolean(panel),monitorPort:panel?.port||cfg.monitorPort,monitorData:process.env.LLAMA_MANAGER_DATA?path.join(DATA,'monitor'):path.join(APP_HOME,'llama-monitor','data'),modelPort:cfg.port});
  await saveJson(stateFile,{id,status:'running',stage:'Подготовка',version:release.latest,startedAt:Date.now(),log:path.join(DATA,'update.log')});
  const log=await open(path.join(DATA,'update.log'),'a');
  let child;try{child=spawn(process.execPath,[path.join(directory,'worker.mjs'),path.join(directory,'request.json')],{cwd:directory,detached:true,windowsHide:true,stdio:['ignore',log.fd,log.fd]});await new Promise((resolve,reject)=>{child.once('spawn',resolve);child.once('error',reject);});}finally{await log.close();}
  // The worker claims the lock after launch; leave it held by this process until then.
  child.unref();return {id,status:'running',version:release.latest};
 }catch(error){await handle.close().catch(()=>{});if((await readJson(lockFile))?.id===id)await unlink(lockFile).catch(()=>{});throw error;}
}
