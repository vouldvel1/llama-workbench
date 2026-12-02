export function argumentRows(args){const rows=[];for(let i=0;i<args.length;i++){const key=args[i];let value='';if(i+1<args.length&&(!args[i+1].startsWith('-')||/^-[\d.]+$/.test(args[i+1])))value=args[++i];rows.push({key,value,enabled:true});}return rows;}
export function reconcileRows(launch){const args=launch.argsOverride;if(!Array.isArray(args))return launch.argRows;const rows=launch.argRows;if(Array.isArray(rows)&&JSON.stringify(rows.filter(r=>r.enabled).flatMap(r=>[r.key,...(r.value!==''?[r.value]:[])]).filter(Boolean))===JSON.stringify(args))return structuredClone(rows);return [...argumentRows(args),...(rows||[]).filter(r=>!r.enabled).map(r=>({...r}))];}
export function synchronizeLaunch(cfg){
 const next=structuredClone(cfg);if(!Array.isArray(next.launch?.argsOverride))return next;
 const launch=next.launch;if(Array.isArray(launch.argRows))launch.argRows=reconcileRows(launch);
 const aliases={model:['-m','--model'],context:['-c','--ctx-size'],threads:['-t','--threads'],port:['--port'],gpuLayers:['-ngl','--gpu-layers','--n-gpu-layers'],parallel:['-np','--parallel'],batch:['-b','--batch-size'],ub:['-ub','--ubatch-size'],fa:['-fa','--flash-attn'],kvK:['-ctk','--cache-type-k'],kvV:['-ctv','--cache-type-v']};
 const numeric=new Set(['context','threads','port','gpuLayers','parallel','batch','ub']);
 for(const row of argumentRows(launch.argsOverride)){const split=row.key.indexOf('='),key=split<0?row.key:row.key.slice(0,split),value=split<0?row.value:row.key.slice(split+1);for(const [field,names]of Object.entries(aliases))if(names.includes(key)){const target=['model','context','threads','port'].includes(field)?next:launch;target[field]=numeric.has(field)?Number(value):value;}}
 return next;
}
