import path from 'node:path';
import os from 'node:os';
import {mkdtemp,readFile,unlink,rm} from 'node:fs/promises';
import {spawn} from 'node:child_process';
import {randomUUID} from 'node:crypto';

const configString=value=>'"'+String(value).replaceAll('\\','\\\\').replaceAll('"','\\"').replaceAll('\r','').replaceAll('\n','')+'"';
export function curlResponseHeaders(text){
 const sections=text.split(/\r?\n\r?\n/).filter(s=>/^HTTP\/\S+ \d{3}/.test(s));
 const last=sections.at(-1)||'',status=Number(last.match(/^HTTP\/\S+ (\d{3})/)?.[1]),headers={};
 for(const line of last.split(/\r?\n/).slice(1)){const i=line.indexOf(':');if(i>0)headers[line.slice(0,i).toLowerCase()]=line.slice(i+1).trim();}
 return {status,headers};
}
export async function curlTransport(executable){
 const root=path.resolve(os.tmpdir()),directory=await mkdtemp(path.join(root,'llama-curl-'));
 return {
  async range(url,{start,end,total,headers={},etag,signal,onProgress}){
   signal?.throwIfAborted();
   const headerFile=path.join(directory,randomUUID()+'.headers'),data=Buffer.allocUnsafe(end-start+1);let received=0,error=null,stderr='';
   const lines=['url = '+configString(url)];
   for(const [name,value]of Object.entries({...headers,'Accept-Encoding':'identity',Range:`bytes=${start}-${end}`,...(etag&&!etag.startsWith('W/')?{'If-Range':etag}:{})})){
    if(/[\r\n]/.test(name+value))throw Error('Недопустимый заголовок загрузки.');lines.push('header = '+configString(name+': '+value));
   }
   const child=spawn(executable,['--config','-','--location','--proto','=http,https','--proto-redir','=http,https','--max-redirs','10','--silent','--show-error','--fail','--connect-timeout','15','--max-time','120','--speed-time','30','--speed-limit','1024','--dump-header',headerFile],{windowsHide:true,stdio:['pipe','pipe','pipe'],signal});
   child.on('error',e=>error=e);
   child.stderr.on('data',bytes=>{stderr=(stderr+bytes).slice(-2000);});
   child.stdout.on('data',bytes=>{if(received+bytes.length>data.length){error=Object.assign(Error('Сервер проигнорировал диапазон загрузки.'),{code:'RANGE_UNSUPPORTED'});child.kill();return;}data.set(bytes,received);received+=bytes.length;onProgress?.(received);});
   child.stdin.on('error',()=>{});child.stdin.end(lines.join('\n')+'\n');
   const code=await new Promise(resolve=>child.once('close',resolve));
   const response=curlResponseHeaders(await readFile(headerFile,'utf8').catch(()=>''));await unlink(headerFile).catch(()=>{});
   signal?.throwIfAborted();
   if([429,503].includes(response.status))throw Object.assign(Error('Сервер временно ограничил загрузку.'),{code:'HTTP_THROTTLED',retryAfter:Math.min(10,Number(response.headers['retry-after'])||0)*1000});
   if([401,403].includes(response.status))throw Object.assign(Error('Временная ссылка на файл истекла или отклонена.'),{code:'HTTP_AUTH_EXPIRED'});
   if(error)throw error;
   if(code!==0)throw Error('Системный загрузчик: '+(stderr.trim()||'код '+code));
   if(response.status!==206||response.headers['content-range']!==`bytes ${start}-${end}/${total}`||(etag&&response.headers.etag&&etag!==response.headers.etag))throw Object.assign(Error('Сервер прислал неверный диапазон загрузки.'),{code:'RANGE_UNSUPPORTED'});
   if(received!==data.length)throw Error('Диапазон получен не полностью.');return data;
  },
  async close(){if(path.dirname(directory)!==root||!path.basename(directory).startsWith('llama-curl-'))throw Error('Неверная временная папка загрузки.');await rm(directory,{recursive:true,force:true,maxRetries:3,retryDelay:100});}
 };
}
