import {createHash} from 'node:crypto';
import {ownedState} from '../llama-manager/lib.mjs';
export async function serverActivity(state=undefined){
 if(state===undefined)state=await ownedState();
 if(!state)return {status:'offline',activeSlots:0,slots:[],identity:null};
 const identity=createHash('sha256').update(JSON.stringify([state.process_id,state.fingerprint?.token])).digest('hex');
 const base={pid:state.process_id,identity,activeSlots:0,slots:[]};
 try{const r=await fetch(`http://${state.connectHost||'127.0.0.1'}:${state.port}/slots`,{signal:AbortSignal.timeout(3000)});if(!r.ok)throw Error();const slots=await r.json();if(!Array.isArray(slots))throw Error();const active=slots.filter(s=>s.is_processing);return {...base,status:active.length?'busy':'idle',activeSlots:active.length,slots:active.map(s=>({id:s.id,task:s.id_task}))};}
 catch{return {...base,status:'unknown'};}
}
export function requireIdle(activity,body={}){
 if(activity.status==='offline')return;
 if(body.interrupt===true&&(!body.interruptFor||body.interruptFor===activity.identity))return;
 if(activity.status==='idle'&&!body.interrupt)return;
 const error=Error(activity.status==='unknown'?'Не удалось проверить активные запросы. Подтверди принудительное прерывание.':'Модель выполняет запрос. Выбери: дождаться завершения или прервать запрос.');error.code='CONFIRM_INTERRUPT';error.details=activity;throw error;
}
