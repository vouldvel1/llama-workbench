import path from 'node:path';
import {mkdir,writeFile,readFile} from 'node:fs/promises';
import {spawn} from 'node:child_process';
import {randomUUID} from 'node:crypto';
import {DATA,run,which} from './lib.mjs';
export async function installDependencies(plan,{terminal=false,report=()=>{}}={}){
 if(!plan.dependencies)throw Error('Для этого плана нет шага зависимостей.');
 const deps=plan.dependencies;if(deps.system?.atomic)throw Error(deps.notes.join(' '));
 if(!deps.commands.length)throw Error('Автоматического установщика SDK для этой системы нет. '+(deps.notes||[]).join(' '));
 if(process.platform==='win32'){
  if(!await which('winget.exe'))throw Error('Нужен Windows App Installer (winget): https://aka.ms/getwinget');
  for(const [command,...args]of deps.commands){report('Установка '+(args[args.indexOf('--id')+1]||command));await run(command,args);}
  report('Зависимости установлены. Проверяем ещё раз.');return;
 }
 if(terminal){for(const [command,...args]of deps.commands)await run('sudo',[command,...args]);return;}
 const directory=path.join(DATA,'dependencies',randomUUID());await mkdir(directory,{recursive:true});
 const script=path.join(directory,'install.sh'),result=path.join(directory,'result');
 // Only fixed package-manager commands from the reviewed plan enter the script. Paths are shell-quoted.
 const quote=value=>"'"+value.replaceAll("'","'\\''")+"'";
 await writeFile(script,'#!/usr/bin/env bash\nset -euo pipefail\nRESULT='+quote(result)+'\ntrap \'code=$?; printf "%s" "$code" > "$RESULT"\' EXIT\n'+deps.commands.map(args=>'sudo '+args.map(quote).join(' ')).join('\n')+'\necho "Dependencies installed. Return to Workbench."\n',{mode:0o755});
 const candidates=[['x-terminal-emulator',['-e','bash',script]],['gnome-terminal',['--wait','--','bash',script]],['konsole',['-e','bash',script]],['xfce4-terminal',['--disable-server','-x','bash',script]]];
 const chosen=(await Promise.all(candidates.map(async([name,args])=>await which(name)?{name,args}:null))).find(Boolean);if(!chosen)throw Error('Не найден графический терминал. Установите зависимости из терминального меню Workbench или скачайте скрипт.');
 report('В открытом терминале подтвердите установку и введите пароль sudo.');
 const child=spawn(chosen.name,chosen.args,{stdio:'ignore'});let launchError=null;child.on('error',error=>launchError=error);child.on('exit',code=>{if(code)launchError=Error('Терминал завершился с кодом '+code);});
 for(let i=0;i<3600;i++){if(launchError)throw launchError;const code=await readFile(result,'utf8').catch(()=>null);if(code!==null){if(code!=='0')throw Error('Установка зависимостей прервана или завершилась с ошибкой. Повторите проверку.');return;}await new Promise(r=>setTimeout(r,1000));}throw Error('Истекло время ожидания установки зависимостей. Повторите проверку.');
}
