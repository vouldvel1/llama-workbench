import {readFile} from 'node:fs/promises';
import {execFile} from 'node:child_process';
import {promisify} from 'node:util';
import {which} from './lib.mjs';
const exec=promisify(execFile);
export function parseOSRelease(text){const result={};for(const line of text.split(/\r?\n/)){const m=line.match(/^([A-Z_]+)=(.*)$/);if(m)result[m[1]]=m[2].replace(/^(["'])(.*)\1$/,'$2');}return result;}
export function linuxFamily(info){const ids=[info.ID,...(info.ID_LIKE||'').split(/\s+/)];if(ids.some(id=>['arch','manjaro','endeavouros'].includes(id)))return 'arch';if(ids.some(id=>['fedora','rhel','centos','rocky','almalinux'].includes(id)))return 'fedora';if(ids.some(id=>['debian','ubuntu','linuxmint','pop'].includes(id)))return 'debian';if(ids.some(id=>['opensuse','opensuse-tumbleweed','opensuse-leap','suse','sles'].includes(id)))return 'suse';return 'generic';}
export async function detectLinux(){let info={};try{info=parseOSRelease(await readFile('/etc/os-release','utf8'));}catch{}let atomic=false;try{await readFile('/run/ostree-booted');atomic=true;}catch{}return {...info,family:linuxFamily(info),name:info.PRETTY_NAME||'Linux',atomic};}
export function dependencyPlan(system,backend='vulkan',vendor='amd'){
 if(!['cpu','vulkan','cuda','hip'].includes(backend)||!['amd','intel','nvidia'].includes(vendor))throw Error('Неизвестный ускоритель.');
 const family=system.family,base={arch:['base-devel','cmake','ninja','git','tar'],fedora:['gcc','gcc-c++','make','cmake','ninja-build','git','tar'],debian:['build-essential','cmake','ninja-build','git','tar'],suse:['gcc','gcc-c++','make','cmake','ninja','git','tar']};
 const vulkan={arch:['vulkan-headers','vulkan-icd-loader','shaderc','spirv-headers','vulkan-tools',...(vendor==='amd'?['vulkan-radeon']:vendor==='intel'?['vulkan-intel']:[])],fedora:['vulkan-headers','vulkan-loader-devel','glslc','spirv-headers-devel','vulkan-tools',...(vendor!=='nvidia'?['mesa-vulkan-drivers']:[])],debian:['libvulkan-dev','glslc','spirv-headers','vulkan-tools',...(vendor!=='nvidia'?['mesa-vulkan-drivers']:[])],suse:['vulkan-devel','shaderc','spirv-headers-devel','vulkan-tools',...(vendor!=='nvidia'?['libvulkan_radeon','libvulkan_intel'].filter(x=>x.endsWith('_'+(vendor==='amd'?'radeon':'intel'))):[])]};
 const hip={arch:['hip-runtime-amd','hipblas','rocblas','rocm-llvm'],fedora:['rocm-hip-devel','hipblas-devel','rocblas-devel']};
 const packages=[...(base[family]||[]),...(backend==='vulkan'?(vulkan[family]||[]):[]),...(backend==='cuda'&&family==='arch'?['cuda']:[]),...(backend==='hip'?(hip[family]||[]):[])];
 const commands=family==='arch'?[['pacman','-S','--needed',...packages]]:family==='fedora'?[['dnf','install','-y',...packages]]:family==='debian'?[['apt-get','update'],['apt-get','install','-y',...packages]]:family==='suse'?[['zypper','--non-interactive','install',...packages]]:[];
 const notes=[];if(family==='generic')notes.push('Неизвестный дистрибутив: установите C/C++ компилятор, CMake, Ninja, Git и tar; для Vulkan также Vulkan SDK, glslc и SPIR-V headers. После проверки инструментов доступна обычная сборка из исходников.');
 if(backend==='cuda'&&family!=='arch')notes.push('Нужен CUDA Toolkit с nvcc. Используйте официальный установщик NVIDIA для своей версии Linux: https://developer.nvidia.com/cuda-downloads');
 if(backend==='hip'){notes.push('ROCm/HIP требует совместимой AMD GPU и SDK. RX 5700 XT (RDNA1) не поддерживается официально; для неё рекомендуется Vulkan. Совместимость Bonsai PQ/PTQ зависит от выбранной сборки.');if(!hip[family])notes.push('Установите официальный ROCm SDK с hipconfig, hipcc, hipBLAS и rocBLAS для своей версии Linux: https://rocm.docs.amd.com/projects/install-on-linux/en/latest/');}
 if(system.atomic)notes.push('Обнаружена система OSTree/Atomic. Запускайте Workbench внутри toolbox/distrobox с доступом к GPU; системные пакеты на хосте этот мастер не устанавливает.');
 const required=['git','cmake','ninja','c++','tar',...(backend==='cuda'?['nvcc']:backend==='hip'?['hipconfig','hipcc']:backend==='vulkan'?['glslc']:[])];
 const script='#!/usr/bin/env bash\nset -euo pipefail\n'+(system.atomic?'echo "Run Workbench inside a toolbox/distrobox container." >&2\nexit 1\n':commands.length?commands.map(args=>'sudo '+args.join(' ')).join('\n')+'\n':'echo "Install build dependencies with your distribution package manager, then retry."\n')+(backend==='cuda'&&family!=='arch'?'command -v nvcc >/dev/null || { echo "Install NVIDIA CUDA Toolkit, reopen terminal and retry." >&2; exit 1; }\n':'');
 return {system,packages,commands,required,notes,script};
}
export async function checkDependencies(plan,{find=which,execute=exec}={}){
 const missingTools=(await Promise.all(plan.required.map(async name=>await find(name)||(['hipconfig','hipcc'].includes(name)&&await find('/opt/rocm/bin/'+name))?null:name))).filter(Boolean),missingPackages=[];
 if(!plan.system.atomic){for(const pkg of plan.packages){let args,command;
  if(plan.system.family==='arch'){command='pacman';args=['-Q',pkg];}
  else if(plan.system.family==='debian'){command='dpkg-query';args=['-W','-f=${Status}',pkg];}
  else{command='rpm';args=['-q',pkg];}
  try{const r=await execute(command,args,{timeout:10000});if(command==='dpkg-query'&&!r.stdout.includes('install ok installed'))missingPackages.push(pkg);}catch{missingPackages.push(pkg);}
 }}
 return {missingTools,missingPackages,missing:[...new Set([...missingTools,...missingPackages])],needsDependencies:missingTools.length>0||missingPackages.length>0};
}
