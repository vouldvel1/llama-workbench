import os from 'node:os';
export function localAddresses(interfaces=os.networkInterfaces()) {
 const result=new Set(['localhost','127.0.0.1','::1','0.0.0.0',os.hostname().toLowerCase()]);
 for(const entries of Object.values(interfaces))for(const item of entries||[])result.add(item.address.toLowerCase().split('%')[0]);
 return result;
}
export function allowedHost(hostname,interfaces){return localAddresses(interfaces).has(hostname.toLowerCase().replace(/^\[|\]$/g,'').split('%')[0]);}
export function networkURLs(port,interfaces=os.networkInterfaces()){
 return [...new Set(Object.values(interfaces).flatMap(entries=>(entries||[]).filter(item=>!item.internal&&(item.family==='IPv4'||item.family===4)).map(item=>`http://${item.address}:${port}`)))];
}
