import path from 'node:path';
import {createHash,randomUUID} from 'node:crypto';
import {DATA,portableValue,readJson,saveJson,settings,saveSettings,launchPlan} from '../llama-manager/lib.mjs';
const fields=['server','model','context','threads','port','backend','profile','launch','connectHost'];
export const profileValues=cfg=>Object.fromEntries(fields.filter(key=>cfg[key]!==undefined).map(key=>[key,structuredClone(cfg[key])]));
export function launchSignature(cfg){try{const p=launchPlan(cfg);return createHash('sha256').update(JSON.stringify([p.executable,p.args,Object.entries(p.preset.env||{}).sort()])).digest('hex');}catch{return null;}}
export class Profiles {
 constructor(validate,directory=DATA){this.validate=validate;this.directory=directory;this.file=path.join(directory,'custom-profiles.json');this.queue=Promise.resolve();}
 serial(fn){const next=this.queue.then(fn);this.queue=next.catch(()=>{});return next;}
 async list(){return portableValue(await readJson(this.file))||[];}
 async remember(item){if(item){const file=path.join(this.directory,'profile-history',item.id+'.json');await saveJson(file,portableValue([structuredClone(item),...(portableValue(await readJson(file))||[])].slice(0,10),true));}}

 async initialise(){return this.serial(async()=>{const cfg=await settings();if(cfg.profileSystemVersion)return;const list=await this.list();if(cfg.server&&cfg.model){let valid;try{valid=this.validate(cfg,cfg);}catch{return;}let selected=list.find(p=>launchSignature(p.cfg)===launchSignature(valid));if(!selected){selected={id:randomUUID(),name:'Текущий рабочий запуск',cfg:profileValues(valid),createdAt:Date.now(),updatedAt:Date.now()};list.push(selected);await saveJson(this.file,portableValue(list,true));}await saveJson(path.join(this.directory,'before-profile-system.json'),cfg);await saveSettings({...cfg,selectedProfileId:selected.id,profileSystemVersion:1});}});}
 async save({id,name,cfg,select=false,expectedUpdatedAt},base){return this.serial(async()=>{
  const cleanName=String(name||'').trim();if(!cleanName||cleanName.length>80)throw Error('Название профиля: от 1 до 80 символов.');
  const value=this.validate(cfg,base||await settings()),list=await this.list();const index=id?list.findIndex(p=>p.id===id):-1;
  if(id&&index<0)throw Error('Профиль не найден. Обновите список.');
  if(expectedUpdatedAt&&index>=0&&list[index].updatedAt!==expectedUpdatedAt)throw Error('Профиль уже изменён в другой вкладке. Откройте его заново.');
  const previous=index>=0?list[index]:null;await this.remember(previous);
  const item={id:previous?.id||randomUUID(),name:cleanName,cfg:profileValues(value),createdAt:previous?.createdAt||Date.now(),updatedAt:Math.max(Date.now(),(previous?.updatedAt||0)+1)};
  if(index>=0)list[index]=item;else list.push(item);await saveJson(this.file,portableValue(list,true));
  if(select||(previous&&(await settings()).selectedProfileId===item.id)){const old=await settings();await saveJson(path.join(this.directory,'settings-backup.json'),old);await saveSettings({...old,downloadDir:value.downloadDir,modelDirs:value.modelDirs,...item.cfg,selectedProfileId:item.id,profileSystemVersion:1});}
  return item;
 });}
 async select(id){return this.serial(async()=>{const item=(await this.list()).find(p=>p.id===id);if(!item)throw Error('Профиль не найден.');const old=await settings(),cfg=this.validate(item.cfg,old);await saveJson(path.join(this.directory,'settings-backup.json'),old);await saveSettings({...cfg,selectedProfileId:id,profileSystemVersion:1});return item;});}
 async remove(id){return this.serial(async()=>{const list=await this.list(),item=list.find(p=>p.id===id);if(!item)throw Error('Профиль не найден.');await this.remember(item);await saveJson(this.file,portableValue(list.filter(p=>p.id!==id),true));const cfg=await settings();if(cfg.selectedProfileId===id)await saveSettings({...cfg,selectedProfileId:null});return {ok:true};});}
 async undo(id){return this.serial(async()=>{const list=await this.list(),index=list.findIndex(p=>p.id===id);if(index<0)throw Error('Профиль не найден.');const file=path.join(this.directory,'profile-history',list[index].id+'.json'),history=portableValue(await readJson(file))||[];if(!history.length)throw Error('У профиля пока нет предыдущей версии.');const restored={...history.shift(),updatedAt:Math.max(Date.now(),list[index].updatedAt+1)};list[index]=restored;await saveJson(this.file,list);await saveJson(file,portableValue(history,true));const cfg=await settings();if(cfg.selectedProfileId===id)await saveSettings({...cfg,...restored.cfg});return restored;});}
 async summary(cfg,running){const list=await this.list(),selected=list.find(p=>p.id===cfg.selectedProfileId);const matches=running?launchSignature(running)===launchSignature(cfg):null;return {selectedId:selected?.id||null,selectedName:selected?.name||'Несохранённая конфигурация',runningMatches:matches,profiles:list};}
}
