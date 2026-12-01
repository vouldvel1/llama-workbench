import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {readFile,writeFile,mkdir,readdir,stat,unlink} from 'node:fs/promises';
import {createHash} from 'node:crypto';
import {execFileSync} from 'node:child_process';
export const root=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'..');
export async function releaseFiles(directory=root){
 const rootNames=['CHANGELOG.md','README.md','README.txt','package.json','LLAMA.cmd','Console.cmd','Web.cmd','Stop-Site.cmd','llama.sh','terminal.sh','install.ps1','install.sh','Register-Command.ps1','register-command.sh'];
 const files=[];
 for(const name of rootNames)if(await stat(path.join(directory,name)).catch(()=>null))files.push(name);
 async function scan(relative,accept){for(const entry of await readdir(path.join(directory,relative),{withFileTypes:true})){const file=relative+'/'+entry.name;if(entry.isDirectory())await scan(file,accept);else if(entry.isFile()&&accept(file))files.push(file);}}
 for(const folder of ['bin','scripts','test'])await scan(folder,()=>true);
 for(const folder of ['llama-manager','llama-monitor']){
  for(const entry of await readdir(path.join(directory,folder),{withFileTypes:true}))if(entry.isFile()&&(/\.(?:mjs|ps1|cmd|sh)$/.test(entry.name)||['bonsai-catalog.json','validation.json'].includes(entry.name)))files.push(folder+'/'+entry.name);
  await scan(folder+'/test',()=>true);
 }
 await scan('llama-monitor/dist',()=>true);
 await scan('llama-launchers',file=>/\.(?:cmd|sh)$/.test(file));
 return files.sort();
}
export async function buildRelease(){
 const directory=path.join(root,'release');await mkdir(directory,{recursive:true});
 const files=await releaseFiles(),list=path.join(directory,'files.json');await writeFile(list,JSON.stringify(files));
 const zip=path.join(directory,'llama-workbench.zip'),tar=path.join(directory,'llama-workbench.tar.gz');
 for(const file of [zip,tar])await unlink(file).catch(e=>{if(e.code!=='ENOENT')throw e;});
 if(process.platform==='win32')execFileSync('powershell.exe',['-NoProfile','-ExecutionPolicy','Bypass','-File',path.join(root,'scripts/package-zip.ps1'),'-Root',root,'-Output',zip,'-FileList',list],{stdio:'inherit'});
 else execFileSync('zip',['-q',zip,...files],{cwd:root,stdio:'inherit'});
 execFileSync('tar',['-czf',tar,...files],{cwd:root,stdio:'inherit'});
 const lines=[];for(const name of ['llama-workbench.zip','llama-workbench.tar.gz'])lines.push(createHash('sha256').update(await readFile(path.join(directory,name))).digest('hex')+'  '+name);
 await writeFile(path.join(directory,'SHA256SUMS'),lines.join('\n')+'\n');
 console.log('Packaged '+files.length+' program files in release/');return files;
}
if(process.argv[1]&&path.resolve(process.argv[1])===fileURLToPath(import.meta.url))await buildRelease();
