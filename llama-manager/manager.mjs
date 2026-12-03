import {updateCommand} from './update-cli.mjs';
import {isUpdating} from './update.mjs';
import {terminalTools,updateArgument} from './console-tools.mjs';
import {startPanel,stopPanel,panelState} from './panel.mjs';
import { spawn } from 'node:child_process';
import { mkdir, readFile, stat, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { ROOT, APP_HOME, DATA, LAUNCHERS, PRESETS, settings, saveSettings, models, cleanPath, which, exists, readJson, saveJson, launchPlan, startServer, stopServer, ownedState, serverRequest, hfFiles, hfUrl, download, bonsaiCatalog, run, configurationFingerprint, modelContext, contextChoices } from './lib.mjs';
import { installLlama, installOpenCode, openCodeConfig } from './install.mjs';
import { tune } from './autotune.mjs';
import { choose, prompt, heading, note, continueMenu, progressBar, interactiveTerminal } from './ui.mjs';

process.chdir(APP_HOME);
const flags = process.argv.slice(2);
function flag(name, fallback) { const i = flags.indexOf(name); return i < 0 ? fallback : flags[i + 1]; }
const cfg = await settings();
for (const [key, name] of [['server', '--binary'], ['model', '--model']]) if (flags.includes(name)) cfg[key] = cleanPath(flag(name));
if (flags.includes('--port')) cfg.port = Number(flag('--port'));
if (flags.includes('--profile')) { cfg.profile = flag('--profile'); cfg.launch = {}; }
if (flags.includes('--context')) cfg.context = Number(flag('--context'));
let cancelled = false,terminalSessionTools=null;
async function ask(question, fallback = '') { return prompt(question, fallback); }
async function select(title, list, format = String) {
  if (!list.length) { console.log('Список пуст.'); return null; }
  if (interactiveTerminal) {
    const result = await choose({ title, items: list.map(value => ({ value, label: format(value), description: value?.description || '' })), subtitle: 'Готовые варианты · стрелки и Enter · / для поиска' });
    if (result === null) cancelled = true;
    return result;
  }
  let page = 0, filter = '', filtered = list;
  for (;;) {
    console.log(`\n${title} (${filtered.length})`);
    const subset = filtered.slice(page * 12, page * 12 + 12);
    subset.forEach((value, i) => console.log(` ${i + 1}. ${format(value)}`));
    const answer = await ask('Номер, n — дальше, p — назад, /текст — поиск, 0 — назад');
    if (answer === '0') return null;
    if (answer === 'n') { page = Math.min(Math.max(0, Math.ceil(filtered.length / 12) - 1), page + 1); continue; }
    if (answer === 'p') { page = Math.max(0, page - 1); continue; }
    if (answer.startsWith('/')) { filter = answer.slice(1).toLowerCase(); filtered = list.filter(value => format(value).toLowerCase().includes(filter)); page = 0; continue; }
    const index = Number(answer) - 1;
    if (Number.isInteger(index) && index >= 0 && index < subset.length) return subset[index];
  }
}
const size = value => value ? `${(value / 1e9).toFixed(2)} ГБ` : 'размер уточняется';
async function chooseLocal() {
  const found = await models(cfg.modelDirs);
  const mode = await select('Модели', [{ id:'1',label:`Найденные модели · ${found.length}`,description:'Выбрать готовый GGUF с диска'},{id:'2',label:'Добавить папку',description:'Найти GGUF в другой папке'},{id:'3',label:'Указать файл',description:'Добавить модель по полному пути'},{id:'4',label:'Каталог и скачивание GGUF',description:'Готовые Bonsai и другие репозитории'}], item => item.label).then(item => item?.id);
  if (!mode) return;
  if (mode === '4') return downloadMenu();
  heading('Модели');
  if (mode === '2') { const dir = cleanPath(await ask('Папка с GGUF')); if (!await exists(dir)) throw new Error('Папка не найдена'); cfg.modelDirs = [...new Set([...cfg.modelDirs, dir])]; await saveSettings(cfg); return chooseLocal(); }
  if (mode === '3') { const file = cleanPath(await ask('Путь к .gguf')); if (!/\.gguf$/i.test(file) || !await exists(file)) throw new Error('Файл GGUF не найден'); cfg.model = file; }
  else cfg.model = await select('Модели', found, file => path.basename(file) + (/mmproj|mtp|draft/i.test(file) ? ' [дополнительный компонент / проверь назначение]' : '')) || cfg.model;
  updateArgument(cfg,'model',cfg.model);cfg.selectedProfileId=null;await saveSettings(cfg);
}
async function receiveFiles(repo, selected, all) {
  heading('Скачивание GGUF', selected.name);
  let group = [selected];
  const shard = selected.name.match(/^(.*)-(\d{5})-of-(\d{5})\.gguf$/i);
  if (shard) {
    group = all.filter(file => file.name.startsWith(shard[1] + '-') && file.name.endsWith(`-of-${shard[3]}.gguf`)).sort((a, b) => a.name.localeCompare(b.name));
    if (group.length !== Number(shard[3])) throw new Error('В репозитории найдены не все части GGUF.');
  }
  const total = group.reduce((sum, file) => sum + (file.size || 0), 0);
  console.log(`\n${repo}\n${group.length} файл(а), всего ${size(total)}. Папка: ${cfg.downloadDir}`);
  if ((await ask('Скачать?', 'y')).toLowerCase() !== 'y') return;
  const directory = path.join(cfg.downloadDir, repo.replace('/', '--'));
  await mkdir(directory, { recursive: true });
  const space = await import('node:fs/promises').then(fs => fs.statfs(directory)).catch(() => null);
  if (space && total > Number(space.bavail) * Number(space.bsize)) throw new Error('На диске недостаточно свободного места для файлов.');
  if(terminalSessionTools){await terminalSessionTools.job('download',{repo,file:selected.name});}else for (const file of group) {
    console.log(`\n${file.name}`);
    await download(hfUrl(repo, file.name, file.revision), path.join(directory, path.basename(file.name)), { size: file.size, sha256: file.sha256, onProgress: progressBar() });
    console.log('\nГотово' + (file.sha256 ? ' · SHA-256 проверен' : ''));
  }
  cfg.modelDirs = [...new Set([...cfg.modelDirs, cfg.downloadDir])];
  const main = path.join(directory, path.basename(group[0].name));
  if (!/mmproj|draft/i.test(main) && (await ask('Выбрать скачанную модель для запуска?', 'y')).toLowerCase() === 'y') cfg.model = main;
  updateArgument(cfg,'model',cfg.model);cfg.selectedProfileId=null;await saveSettings(cfg);
}
async function downloadMenu() {
  const options = [
    {id:'1',label:'Готовые варианты Bonsai',description:'Основные серии, размеры и квантизации'},
    {id:'2',label:'Все GGUF Bonsai',description:'Полный обновляемый каталог Hugging Face'},
    {id:'3',label:'Uncensored',description:'GGUF-варианты из каталога сообщества'},
    {id:'4',label:'Свой репозиторий Hugging Face',description:'Указать owner/repository'},
    {id:'5',label:'Прямая ссылка на GGUF',description:'Скачать файл по ссылке, с поддержкой докачки'},
    {id:'6',label:'Обновить каталог',description:'Проверить новые GGUF-репозитории'},
  ];
  const action = (await select('Скачать модель', options, item => item.label))?.id;
  if (!action) return;
  heading('Скачать модель');
  if (action === '6') { const result = await bonsaiCatalog(true); console.log(`Обновлено: ${result.models.length} репозиториев, ${result.models.filter(m => m.uncensored).length} с Uncensored в названии.`); return; }
  if (action === '5') {
    const url = await ask('Прямая HTTP/HTTPS ссылка');
    const filename = path.basename(decodeURIComponent(new URL(url).pathname));
    if (!/\.gguf$/i.test(filename)) throw new Error('Прямая ссылка должна вести на файл .gguf.');
    const checksum = await ask('SHA-256, если известен (Enter — без проверки)');
    const destination = path.join(cfg.downloadDir, filename);
    await download(url, destination, { sha256: checksum || null, onProgress: progressBar() });
    console.log('\nСкачано: ' + destination); cfg.model = destination; cfg.modelDirs = [...new Set([...cfg.modelDirs, cfg.downloadDir])]; await saveSettings(cfg); return;
  }
  let repo;
  if (action === '4') repo = await ask('owner/repository');
  else if (action === '1') {
    const options = [
      { repo: 'prism-ml/Ternary-Bonsai-2.5-27B-GGUF', label: 'Bonsai 2.5 27B · PQ2_0 / PTQ1_0 / Q2_0 · текущая серия' },
      { repo: 'prism-ml/Ternary-Bonsai-2-2B-gguf', label: 'Bonsai 2 2B · лёгкий вариант' },
      { repo: 'prism-ml/Ternary-Bonsai-2-4B-gguf', label: 'Bonsai 2 4B · небольшой' },
      { repo: 'prism-ml/Ternary-Bonsai-2-9B-gguf', label: 'Bonsai 2 9B · средний' },
      { repo: 'prism-ml/Ternary-Bonsai-2-27B-gguf', label: 'Bonsai 2 27B · предыдущая серия' },
      { repo: 'kelsey1337/Ternary-Bonsai-2.5-27B-Uncensored-MTP-GGUF', label: 'Bonsai 2.5 27B Uncensored · сообщество' },
    ];
    repo = (await select('Готовые варианты', options, item => item.label))?.repo;
  } else {
    const catalog = await bonsaiCatalog();
    console.log(`Каталог: ${catalog.updatedAt}. Поиск по имени, например /27B, /2B или /Uncensored. Поддерживаются файлы GGUF, не MLX.`);
    const list = action === '3' ? catalog.models.filter(model => model.uncensored) : catalog.models;
    repo = (await select('Репозитории Bonsai', list, model => `${model.official ? '[PrismML] ' : '[сообщество] '}${model.id}${model.gated ? ' [ограничен доступ]' : ''}`))?.id;
  }
  if (!repo) return;
  const files = await hfFiles(repo);
  if (!files.length) { console.log('В этом репозитории нет GGUF. MLX и safetensors напрямую в llama.cpp не запускаются.'); return; }
  const selected = await select('Файлы GGUF', files, file => `${file.name} · ${size(file.size)}${/mmproj/i.test(file.name) ? ' [проектор]' : /mtp|draft/i.test(file.name) ? ' [MTP / проверь описание]' : ''}`);
  if (selected) await receiveFiles(repo, selected, files);
}
async function monitor() { const state=await startPanel(cfg);console.log('Сайт: http://127.0.0.1:'+state.port); }

async function openCode() {
  const executable = cfg.opencode || await which('opencode');
  if (!executable) throw new Error('Сначала выберите «Установить OpenCode CLI» в главном меню.');
  await serverRequest(cfg, '/health', null, 3000);
  const config = await openCodeConfig(cfg);
  const project = cleanPath(await ask('Рабочая папка для OpenCode', path.join(DATA, 'opencode-project')));
  await mkdir(project, { recursive: true });
  const dest = path.join(project, 'opencode.json');
  const localConfig = await readJson(config);
  const existing = await readJson(dest);
  if (await exists(path.join(project, 'opencode.jsonc')) || (await exists(dest) && !existing)) throw new Error(`В проекте уже есть JSONC/нестандартная конфигурация OpenCode. Она не изменена. Локальный provider сохранён в ${config}; добавьте его в свой конфиг.`);
  if (existing) { await writeFile(dest + '.backup-' + Date.now(), await readFile(dest)); localConfig.providers = { ...existing.providers, ...localConfig.providers }; }
  await saveJson(dest, { ...existing, ...localConfig });
  console.log('Запускается OpenCode с локальной моделью; разрешения инструментов остаются штатными.');
  await run(executable, ['--standalone', project], { cwd: project });
}
async function interactive() {
  const extras=terminalSessionTools=await terminalTools(cfg);
  for (;;) {
    Object.assign(cfg, await settings());
    await extras.refresh();
    const active = await ownedState();
    const entries = [
      {value:'4',label:active?'Перезапустить сервер':'Запустить сервер',description:'Использовать сохранённый профиль со всеми твоими параметрами'},
      {value:'7',label:'Монитор скорости · в терминале',description:'Скорость, минимум/максимум, контекст, расход всех клиентов'},
      {value:'6',label:active?'Остановить сервер':'Сервер остановлен',description:'Остановить только процесс, запущенный менеджером',danger:true},
      {value:'1',label:'Модели',description:'Выбрать GGUF с диска или добавить папку'},
      {value:'5',label:'Подобрать настройки автоматически',description:'Сравнить режимы на выбранной модели и сохранить лучший'},
      {value:'10',label:'Параметры запуска',description:'Все основные поля, независимые K/V, env и любые аргументы'},
      {value:'12',label:'Мои профили',description:'Создать, открыть, скопировать, переименовать, откатить, импортировать или экспортировать'},
      {value:'13',label:'Конфигуратор клиентов',description:'OpenCode 1.x/2.x, Hermes и любой OpenAI-совместимый клиент'},
      {value:'14',label:'Включить / выключить сайт',description:'Управлять панелью отдельно от сервера модели'},
      {value:'17',label:'Обновления Workbench',description:'Проверить и установить новую версию с резервной копией'},
      {value:'16',label:'Папки и оборудование',description:'Домашняя папка Workbench, скачивание, установки и устройства GPU'},
      {value:'15',label:'Открыть сайт в браузере',description:'Включить панель при необходимости и открыть её адрес'},
      {value:'3',label:'Установить llama.cpp',description:'Отдельная копия PrismML / llama.cpp, без перезаписи текущей'},
      {value:'9',label:'Запустить OpenCode',description:'Открыть кодовый агент с локальной моделью'},
      {value:'8',label:'Установить OpenCode CLI',description:'Официальная версия для этой операционной системы'},
      {value:'11',label:'Логи сервера',description:'Последние строки и путь к текущему логу'},
      {value:'0',label:'Выйти',description:'Закрыть меню; работающий сервер останется запущен'},
    ];
    const choice = await choose({title:'Главное меню',items:entries,search:false,status:{running:Boolean(active),platform:process.platform === 'win32'?'Windows':'Linux',model:cfg.model?path.basename(cfg.model):'Модель ещё не выбрана',context:cfg.context?`${cfg.context/1024}K`:'Максимум модели',profile:PRESETS[cfg.profile]?.name.split(' · ')[0]||'Автоподбор'}});
    if (choice === null || choice === '0') return;
    cancelled = false;
    heading(entries.find(item=>item.value===choice)?.label || 'Менеджер');
    try {
      if (choice === '1') await chooseLocal();
      if (choice === '2') await downloadMenu();
      if (choice === '3') await extras.install('llama');
      if (choice === '4') await extras.run(active?'restart':'start');
      if (choice === '5') {
        const goal = await select('Цель автоподбора', [{ id: 'generation', label: 'Быстрее генерация' }, { id: 'prefill', label: 'Быстрее обработка входа' }, { id: 'balanced', label: 'Меньше времени на полный ответ' }], item => item.label);
        if(goal){const policy=await select('Изменения точности',[{id:'preserve',label:'Сравнить KV и GPU; смену точности оставить на проверку'},{id:'allow-kv',label:'Разрешить автоматически менять точность KV'},{id:'allow-all',label:'Разрешить смену KV, выбранного GGUF и своих параметров'}],x=>x.label);if(!policy)continue;const extended=(await ask('Расширенный тест? Включает дополнительные GPU/CPU-варианты и занимает больше времени','n')).toLowerCase()==='y';const modelVariants=[];if((await ask('Сравнить другие скачанные квантизации этой модели?','n')).toLowerCase()==='y'){const available=(await models(cfg.modelDirs)).filter(f=>f!==cfg.model);for(;;){const selected=await select('GGUF той же модели · выбрано '+modelVariants.length,[...available.map(file=>({id:file,label:(modelVariants.includes(file)?'● ':'')+path.basename(file)})),{id:'done',label:'Продолжить'}],x=>x.label);if(!selected||selected.id==='done')break;const i=modelVariants.indexOf(selected.id);if(i>=0)modelVariants.splice(i,1);else if(modelVariants.length<4)modelVariants.push(selected.id);else note('Можно выбрать до четырёх вариантов.');}}let customTrials=[];const customFile=await ask('JSON-файл своих вариантов · Enter — без него');if(customFile)customTrials=JSON.parse(await readFile(cleanPath(customFile),'utf8'));const best=await extras.job('autotune',{goal:goal.id,extended,memorySearch:true,qualityPolicy:policy.id,modelVariants,customTrials});if(best){console.log('Выбрано: '+best.profile);for(const candidate of best.recommendations||[])console.log('На проверку: '+candidate.name);}}
      }
      if (choice === '6') await extras.run('stop');
      if (choice === '7') await extras.statistics();
      if (choice === '8') await extras.install('opencode');
      if (choice === '9') await openCode();
      if (choice === '10') await extras.configure();
      if (choice === '11') await extras.logs();
      if (choice === '12') await extras.profiles();
      if (choice === '13') await extras.clients();
      if (choice === '14') await extras.site();
      if (choice === '15') await openWorkbench();
      if (choice === '16') await extras.paths();
      if (choice === '17' && await extras.updates()==='updated') return;
    } catch (error) { if(error.code === 'UI_CANCELLED') cancelled = true; else { console.log(); note('Не удалось выполнить действие.', 'warning'); console.log('  '+error.message); } }
    if (!cancelled) await continueMenu();
  }
}
async function openWorkbench(section='monitor') {
  const panel=await startPanel(cfg);
  const url=`http://127.0.0.1:${panel.port}/#${section}`;
  const {execFile}=await import('node:child_process');
  const child=process.platform==='win32'?execFile('rundll32.exe',['url.dll,FileProtocolHandler',url],{windowsHide:true}):execFile('xdg-open',[url]);
  child.on('error',()=>console.log('Откройте '+url));
}
try {
  if(await isUpdating()&&!flags.some(x=>['--stop-site','--site-status','--status','--help','--check-updates'].includes(x)))throw Error('Идёт обновление Workbench. Дождитесь завершения.');
  if(flags.includes('--update')||flags.includes('--check-updates'))await updateCommand(flags.includes('--check-updates'));
  else if(flags.includes('--choose-ui')){const mode=await choose({title:'Чем пользоваться?',items:[{value:'site',label:'Сайт · открыть панель в браузере',description:'Графики, настройки, установка и профили'},{value:'terminal',label:'Терминал · полное управление без сайта',description:'Те же настройки, профили, установка, live логи и мониторинг'},{value:'stop',label:'Выключить сайт',description:'Сервер модели продолжит работать'},{value:'exit',label:'Выйти'}],search:false});if(mode==='site')await openWorkbench();if(mode==='terminal')await interactive();if(mode==='stop')console.log(await stopPanel()?'Сайт выключен.':'Сайт уже выключен.');}
  else if(flags.includes('--stop-site')){const api=(await terminalTools(cfg)).api;const state=await api.get('state');if(state.jobs.some(j=>j.status==='running'))throw Error('Дождись завершения текущей операции.');console.log(await stopPanel()?'Сайт выключен.':'Сайт уже выключен.');}
  else if(flags.includes('--site-status'))console.log(JSON.stringify(await panelState(),null,2));
  else if (flags.includes('--workbench')) await openWorkbench();
  else if (flags.includes('--help')) console.log('node manager.mjs [--update | --check-updates | --check | --status | --stop | --start | --workbench | --stop-site | --site-status | --console | --choose-ui | --monitor | --refresh-catalog | --autotune]\nOptions: --profile generation|prefill|universal|cpu|compatible --binary PATH --model PATH --port 8080\nAutotune: --goal generation|prefill|balanced --extended. No arguments: interactive menu.');
  else if (flags.includes('--check')) console.log(JSON.stringify({ platform: process.platform, node: process.version, settings: cfg, serverExists: await exists(cfg.server), modelExists: await exists(cfg.model), models: await models(cfg.modelDirs), presets: PRESETS }, null, 2));
  else if (flags.includes('--status')) console.log(JSON.stringify(await ownedState(), null, 2));
  else if (flags.includes('--refresh-catalog')) { const catalog = await bonsaiCatalog(true); console.log(`${catalog.models.length} repositories, ${catalog.models.filter(item => item.uncensored).length} Uncensored`); }
  else if (flags.includes('--stop')) console.log(await stopServer() ? 'Сервер остановлен.' : 'Нет собственного сервера.');
  else if (flags.includes('--start')) {
    let best = null;
    if (cfg.profile === 'auto') { best = await readJson(path.join(DATA, 'profiles', await configurationFingerprint(cfg) + '.json')); if (!best) throw new Error('Для этой модели и размера контекста ещё не выполнен автоподбор.'); }
    const state = await startServer(cfg, best?.profile || cfg.profile, best?.override || {});
    await saveSettings(cfg);
    if(flags.includes('--json')) console.log(JSON.stringify(state, null, 2));
    else { heading('Сервер готов'); note(path.basename(cfg.model),'text'); note(`Контекст: ${cfg.context||'по модели'} · ${PRESETS[best?.profile||cfg.profile]?.name || 'Автоподбор'}`); note(`http://127.0.0.1:${cfg.port}`,'accent'); note('Остановить: Stop.cmd или пункт «Остановить сервер» в меню.'); }
  }
  else if (flags.includes('--monitor')) await monitor();
  else if (flags.includes('--autotune')) console.log(JSON.stringify(await (await terminalTools(cfg)).job('autotune',{goal:flag('--goal','balanced'),extended:flags.includes('--extended')}),null,2));
  else await interactive();
} catch (error) { console.error(error.message); process.exitCode = 1; }
