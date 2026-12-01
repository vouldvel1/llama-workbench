import {curlTransport} from './curl-download.mjs';
import {open} from 'node:fs/promises';
import {setTimeout as pause} from 'node:timers/promises';
// Only completed, ordered blocks reach the .part file; interruption preserves a contiguous prefix.
export async function parallelDownload(url,file,{offset,total,headers={},etag,signal,onProgress,connections=8,getConnections=()=>connections,curl,resolvedURL,chunkSize=4*1024*1024}){
 const stop=new AbortController(),combined=signal?AbortSignal.any([signal,stop.signal]):stop.signal;
 const native=curl?await curlTransport(curl):null;
 const count=Math.ceil((total-offset)/chunkSize),pending=new Map(),progress=new Map();let committed=offset,last=0,nextIndex=0;
 const limit=()=>Math.max(1,Math.min(16,Math.floor(Number(getConnections()))||1));
 const notify=force=>{if(force||Date.now()-last>350){last=Date.now();onProgress?.(committed+[...progress.values()].reduce((a,b)=>a+b,0),total,{connections:Math.min(count,limit()),connectionLimit:limit(),transport:native?'curl':'node'});}};
 async function block(index){const start=offset+index*chunkSize,end=Math.min(total-1,start+chunkSize-1);for(let attempt=0;;attempt++){
  try{
   if(native){const target=resolvedURL||url,crossOrigin=new URL(target).origin!==new URL(url).origin;const targetHeaders=crossOrigin?Object.fromEntries(Object.entries(headers).filter(([name])=>!['authorization','cookie','proxy-authorization'].includes(name.toLowerCase()))):headers;return await native.range(target,{start,end,total,headers:targetHeaders,etag,signal:combined,onProgress:received=>{progress.set(index,received);notify();}});}
   const response=await fetch(url,{headers:{...headers,'Accept-Encoding':'identity',Range:`bytes=${start}-${end}`,...(etag&&!etag.startsWith('W/')?{'If-Range':etag}:{})},signal:AbortSignal.any([combined,AbortSignal.timeout(120000)])});
   if([429,503].includes(response.status)){const retryAfter=Number(response.headers.get('retry-after'));await response.body?.cancel();throw Object.assign(Error('Сервер временно ограничил загрузку.'),{code:'HTTP_THROTTLED',retryAfter:Number.isFinite(retryAfter)?Math.min(10,retryAfter)*1000:0});}
   const range=response.headers.get('content-range');
   if(response.status!==206||range!==`bytes ${start}-${end}/${total}`||(etag&&response.headers.get('etag')&&etag!==response.headers.get('etag'))){await response.body?.cancel();throw Object.assign(Error('Сервер не поддерживает корректную параллельную докачку.'),{code:'RANGE_UNSUPPORTED'});}
   const data=Buffer.allocUnsafe(end-start+1);let cursor=0;
   for await(const chunk of response.body){if(cursor+chunk.length>data.length)throw Error('Размер диапазона превышен.');data.set(chunk,cursor);cursor+=chunk.length;progress.set(index,cursor);notify();}
   if(cursor!==data.length)throw Error('Диапазон получен не полностью.');return data;
  }catch(error){progress.set(index,0);if(error.code==='HTTP_AUTH_EXPIRED'&&resolvedURL){resolvedURL=null;if(!combined.aborted&&attempt<2)continue;}if(combined.aborted||error.code==='RANGE_UNSUPPORTED'||attempt>=2)throw error;await pause(Math.max(error.retryAfter||0,400*2**attempt),undefined,{signal:combined});}
 }}
 const schedule=()=>{while(nextIndex<count&&pending.size<limit()){const index=nextIndex++;const promise=block(index);promise.catch(()=>{});pending.set(index,promise);}};
 let handle;
 try{
  handle=await open(file,offset?'r+':'w');notify(true);schedule();
  for(let i=0;i<count;i++){let bytes=await pending.get(i);let written=0;while(written<bytes.length){const result=await handle.write(bytes,written,bytes.length-written,committed+written);if(!result.bytesWritten)throw Error('Не удалось записать файл.');written+=result.bytesWritten;}committed+=bytes.length;progress.delete(i);pending.delete(i);bytes=null;notify(true);schedule();}
 }finally{stop.abort();await Promise.allSettled([...pending.values()]);await handle?.close();await native?.close();}
 return committed;
}
