import path from 'node:path';
import {execFile} from 'node:child_process';
import {promisify} from 'node:util';
import {mkdir,readdir,copyFile} from 'node:fs/promises';
import {APP_HOME,ROOT,run,which,exists,saveJson} from './lib.mjs';
const exec=promisify(execFile);
export function buildOptions(body={}){
 const repository=body.repository||'';if(repository){const url=new URL(repository);if(url.protocol!=='https:'||url.username||url.password||url.search||url.hash)throw Error('Репозиторий: HTTPS-ссылка без пароля и параметров.');}
 const ref=body.ref||'';if(ref&&(!/^[a-zA-Z0-9][a-zA-Z0-9_./-]{0,199}$/.test(ref)||ref.includes('..')))throw Error('Проверьте ветку, тег или commit.');
 const args=Array.isArray(body.cmakeArgs)?body.cmakeArgs:String(body.cmakeArgs||'').split(/\r?\n/).map(x=>x.trim()).filter(Boolean);
 if(args.length>50||args.some(a=>typeof a!=='string'||! /^-D[A-Za-z0-9_]+(?::[A-Za-z_]+)?=[^\r\n\0]*$/.test(a)))throw Error('Каждый параметр CMake задаётся отдельной строкой: -DИМЯ=значение.');
 const parallel=Number(body.parallel??4);if(!Number.isInteger(parallel)||parallel<1||parallel>128)throw Error('Параллельность сборки: 1–128.');
 return {repository,ref,cmakeArgs:args,parallel};
}
export async function windowsBuildEnvironment(){const {stdout}=await exec('powershell.exe',['-NoProfile','-ExecutionPolicy','Bypass','-File',path.join(ROOT,'windows-build-env.ps1')],{windowsHide:true,maxBuffer:1024*1024,timeout:30000});return JSON.parse(stdout.replace(/^\uFEFF/,''));}
export async function windowsDependencies(backend){
 const env=await windowsBuildEnvironment(),tools=['git','cmake','ninja','cl',...(backend==='cuda'?['nvcc']:backend==='vulkan'?['glslc']:backend==='hip'?['clang++']:[])],missing=[];
 for(const name of tools)try{await exec('where.exe',[name],{env,windowsHide:true});}catch{missing.push(name);}
 if(backend==='hip'&&(!env.HIP_PATH||!await exists(path.join(env.HIP_PATH,'include','hip','hip_runtime.h'))))missing.push('HIP SDK');
 const ids={git:'Git.Git',cmake:'Kitware.CMake',ninja:'Ninja-build.Ninja',cl:'Microsoft.VisualStudio.2022.BuildTools',nvcc:'Nvidia.CUDA',glslc:'KhronosGroup.VulkanSDK'};
 const packages=[...new Set(missing.map(name=>ids[name]).filter(Boolean))];
 const commands=packages.map(id=>['winget.exe','install','--source','winget','--id',id,'--exact','--accept-package-agreements','--accept-source-agreements',...(id==='Microsoft.VisualStudio.2022.BuildTools'?['--override','--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended']:[])]);
 return {missing,needsDependencies:missing.length>0,commands,packages,notes:backend==='hip'&&missing.some(name=>['clang++','HIP SDK'].includes(name))?['Установите AMD HIP SDK с официальной страницы https://rocm.docs.amd.com/projects/install-on-windows/en/latest/ и задайте HIP_PATH. В winget проверенного пакета HIP SDK нет.']:[],system:{family:'windows',name:'Windows'}};
}
export function cudaRuntimeNames(names){return names.filter(name=>/^(?:cudart64|cublas64|cublasLt64|nvrtc64|nvrtc-builtins64)[_\d.\w-]*\.dll$/i.test(name));}
export async function copyCudaRuntime(environment,output){
 const roots=[environment.CUDA_PATH,environment.CUDA_HOME].filter(Boolean);let copied=[];
 for(const root of roots)for(const dir of [path.join(root,'bin','x64'),path.join(root,'bin')])for(const name of cudaRuntimeNames(await readdir(dir).catch(()=>[]))){if(copied.includes(name))continue;await copyFile(path.join(dir,name),path.join(output,name));copied.push(name);}
 if(!copied.some(n=>/^cudart64/i.test(n))||!copied.some(n=>/^cublas64/i.test(n))||!copied.some(n=>/^cublasLt64/i.test(n)))throw Error('Не найдены cudart, cuBLAS или cuBLASLt DLL. Проверьте полный CUDA Toolkit и CUDA_PATH. Сборка не выбрана для запуска.');
 return copied;
}
export async function buildLlama(cfg,source,hipEnvironment){
 const options=buildOptions(cfg.installPlan?.build),backend=cfg.backend||'vulkan';
 const repository=options.repository||`https://github.com/${source==='prism'?'PrismML-Eng':'ggml-org'}/llama.cpp.git`;
 const directory=path.join(cfg.installDir,'custom-'+backend+'-'+Date.now());await mkdir(cfg.installDir,{recursive:true});
 let env=process.platform==='win32'?await windowsBuildEnvironment():backend==='hip'?await hipEnvironment():process.env;
 cfg.onStage?.('download','Получение исходников '+repository);
 await run('git',['clone','--depth','1','--',repository,directory],{env});
 if(options.ref){await run('git',['-C',directory,'fetch','--depth','1','origin',options.ref],{env});await run('git',['-C',directory,'checkout','--detach','FETCH_HEAD'],{env});}
 const output=path.join(directory,'build');cfg.onStage?.('build','Сборка llama.cpp · '+backend);
 const flags=['-DCMAKE_BUILD_TYPE=Release',`-DGGML_VULKAN=${backend==='vulkan'?'ON':'OFF'}`,`-DGGML_CUDA=${backend==='cuda'?'ON':'OFF'}`,`-DGGML_HIP=${backend==='hip'?'ON':'OFF'}`,'-DLLAMA_CURL=OFF'];
 if(process.platform==='win32'&&backend==='cuda'&&env.CUDA_PATH){flags.push('-DCUDAToolkit_ROOT='+env.CUDA_PATH);const compiler=[path.join(env.CUDA_PATH,'bin','nvcc.exe'),path.join(env.CUDA_PATH,'bin','x64','nvcc.exe')];for(const candidate of compiler)if(await exists(candidate)){flags.push('-DCMAKE_CUDA_COMPILER='+candidate);break;}}
 if(process.platform==='win32'&&backend==='hip')flags.push('-DCMAKE_C_COMPILER=clang','-DCMAKE_CXX_COMPILER=clang++');
 await run('cmake',['-S',directory,'-B',output,'-G','Ninja',...flags,...options.cmakeArgs],{env});
 await run('cmake',['--build',output,'--target','llama-server','--parallel',String(options.parallel)],{env});
 const bin=path.join(output,'bin'),server=path.join(bin,process.platform==='win32'?'llama-server.exe':'llama-server');if(!await exists(server))throw Error('Сборка не создала llama-server.');
 let dlls=[];if(process.platform==='win32'&&backend==='cuda'){cfg.onStage?.('runtime','Копирование CUDA DLL из Toolkit');dlls=await copyCudaRuntime(env,bin);}
 cfg.onStage?.('verify','Проверка запуска собранного сервера');await run(server,['--version'],{env});
 const {stdout}=await exec('git',['-C',directory,'rev-parse','HEAD'],{env,windowsHide:true});
 await saveJson(path.join(directory,'installation.json'),{repository,commit:stdout.trim(),backend,cmakeArgs:options.cmakeArgs,dlls,installedAt:new Date().toISOString()});return server;
}
