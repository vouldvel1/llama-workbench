import {installLlama, installOpenCode} from './install.mjs';
let raw='';for await(const chunk of process.stdin)raw+=chunk;
try {
 const {target,cfg,source}=JSON.parse(raw);let lastProgress=0;
 cfg.onStage=(stage,message)=>console.log('EVENT '+JSON.stringify({stage,message}));
 cfg.onProgress=(received,total,extra)=>{if(Date.now()-lastProgress>300||received===total){lastProgress=Date.now();console.log('EVENT '+JSON.stringify({stage:'download',received,total,extra}));}};
 const executable=target==='llama'?await installLlama(cfg,source,cfg.installPlan?.method==='source'||process.platform!=='win32'):await installOpenCode(cfg);
 console.log('RESULT '+JSON.stringify({executable}));
}catch(e){console.error(e.message);process.exitCode=1;}
