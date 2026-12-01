import readline from 'node:readline';
import { createInterface } from 'node:readline/promises';

const ansi = { reset: '\x1b[0m', muted: '\x1b[38;2;134;151;168m', text: '\x1b[38;2;225;233;241m', accent: '\x1b[38;2;168;190;210m', warning: '\x1b[38;2;234;184;119m', selected: '\x1b[48;2;34;45;55m\x1b[38;2;180;199;217m', bold: '\x1b[1m' };
export const interactiveTerminal = Boolean(process.stdin.isTTY && process.stdout.isTTY && (process.platform === 'win32' || process.env.TERM !== 'dumb'));
const colors = interactiveTerminal && !process.env.NO_COLOR;
const paint = (value, color) => colors ? (ansi[color] || '') + value + ansi.reset : value;
export function plain(value) { return String(value ?? '').replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, '').replace(/[\x00-\x1f\x7f]/g, ' '); }
export function fit(value, width) {
  const chars = Array.from(plain(value));
  return chars.length <= width ? chars.join('') : chars.slice(0, Math.max(0, width - 1)).join('') + '…';
}
const width = () => Math.min(104, Math.max(44, (process.stdout.columns || 80) - 4));
const line = () => paint('─'.repeat(width()), 'muted');
export function clear() { if (interactiveTerminal) process.stdout.write('\x1b[2J\x1b[H'); }
export function heading(title, subtitle = '') {
  clear();
  console.log('\n  ' + paint('LLAMA WORKBENCH', 'bold') + paint('  /  ' + title, 'muted'));
  console.log('  ' + line());
  if (subtitle) console.log('  ' + paint(fit(subtitle, width()), 'muted'));
  console.log();
}
export function note(message, kind = 'muted') { console.log('  ' + paint(fit(message, width()), kind)); }
export async function prompt(question, fallback = '', options={}) {
  const rl = createInterface({ input: process.stdin, output: process.stdout });
  try {
    console.log('\n  ' + paint(fit(question, width()), 'text'));
    if (fallback) console.log('  ' + paint('По умолчанию: ' + fit(fallback, width() - 15), 'muted'));
    console.log('  ' + paint('Ctrl+C — отмена', 'muted'));
    const interrupted = new Promise((resolve, reject) => rl.once('SIGINT', () => { const error = new Error('Отменено.'); error.code = 'UI_CANCELLED'; reject(error); }));
    const answer = await Promise.race([rl.question('  ' + paint('› ', 'accent')), interrupted]); return options.allowEmpty?answer.trim():answer.trim() || fallback;
  }
  finally { rl.close(); }
}
function renderMenu({ title, items, index, subtitle, status, search = true }) {
  const w = width();
  const rows = process.stdout.rows || 30;
  const available = Math.max(4, rows - (status ? 17 : 12));
  const start = Math.max(0, Math.min(items.length - available, index - Math.floor(available / 2)));
  const end = Math.min(items.length, start + available);
  const output = ['\x1b[2J\x1b[H', '', '  ' + paint('LLAMA WORKBENCH', 'bold') + paint('  /  ' + title, 'muted'), '  ' + line()];
  if (status) {
    output.push('  ' + paint(status.running ? '● Сервер работает' : '○ Сервер остановлен', status.running ? 'accent' : 'muted') + paint('    ' + status.platform, 'muted'));
    output.push('  ' + paint(fit(status.model, w), 'text'));
    output.push('  ' + paint(fit(`${status.context} контекст    ·    ${status.profile}`, w), 'muted'));
    output.push('  ' + line());
  }
  if (subtitle) output.push('  ' + paint(fit(subtitle, w), 'muted'));
  output.push('');
  for (let i = start; i < end; i++) {
    const item = items[i];
    const prefix = i === index ? ' › ' : '   ';
    const label = fit(prefix + item.label, w);
    output.push('  ' + (i === index ? paint(label.padEnd(w), 'selected') : paint(label, item.danger ? 'warning' : 'text')));
  }
  if (items.length > available) output.push('  ' + paint(`${start + 1}–${end} из ${items.length}   ·   список прокручивается стрелками`, 'muted'));
  output.push('', '  ' + line());
  const detail = items[index]?.description || 'Выбери пункт стрелками и нажми Enter.';
  output.push('  ' + paint(fit(detail, w), 'muted'));
  output.push('  ' + paint(`↑ ↓ выбор   Enter открыть   Esc назад   ${search ? '/ поиск' : 'q выход'}`, 'muted'));
  process.stdout.write(output.join('\n') + '\n');
}
export async function choose({ title, items, subtitle = '', status = null, initial = 0, search = true }) {
  if (!items.length) { heading(title); note('Ничего не найдено.'); return null; }
  if (!interactiveTerminal) {
    console.log(`\n${title}`); items.forEach((item, i) => console.log(`${i + 1}. ${item.label}`));
    const value = await prompt('Номер, 0 — назад');
    const index = Number(value) - 1; return Number.isInteger(index) && index >= 0 && index < items.length ? items[index].value : null;
  }
  let filtered = items, filter = '', notice = '', index = Math.max(0, Math.min(items.length - 1, initial));
  for (;;) {
    const result = await keyMenu({ title, items: filtered, index, subtitle: notice || (filter ? `Поиск: ${filter}  ·  найдено: ${filtered.length}` : subtitle), status, search });
    if (result === null) return null;
    if (result.search) {
      heading(title, 'Поиск по названию');
      filter = await prompt('Что найти? Enter — весь список'); notice = '';
      filtered = items.filter(item => plain(item.label).toLowerCase().includes(filter.toLowerCase())); index = 0;
      if (!filtered.length) { notice = 'Совпадений нет. Показан весь список; / — другой поиск.'; filtered = items; filter = ''; }
      continue;
    }
    return filtered[result.index].value;
  }
}
async function keyMenu(options) {
  return new Promise(resolve => {
    let index = options.index;
    const oldRaw = process.stdin.isRaw;
    readline.emitKeypressEvents(process.stdin);
    process.stdin.setRawMode(true); process.stdin.resume();
    process.stdout.write('\x1b[?25l');
    const render = () => renderMenu({ ...options, index });
    const finish = result => {
      process.stdin.removeListener('keypress', keypress); process.stdout.removeListener('resize', render);
      process.stdin.setRawMode(Boolean(oldRaw)); process.stdin.pause(); process.stdout.write('\x1b[?25h'); resolve(result);
    };
    function keypress(text, key = {}) {
      if (key.ctrl && key.name === 'c' || key.name === 'escape' || key.name === 'q') return finish(null);
      if (key.name === 'up' || key.name === 'k') index = (index - 1 + options.items.length) % options.items.length;
      else if (key.name === 'down' || key.name === 'j') index = (index + 1) % options.items.length;
      else if (key.name === 'home') index = 0;
      else if (key.name === 'end') index = options.items.length - 1;
      else if (key.name === 'pageup') index = Math.max(0, index - 8);
      else if (key.name === 'pagedown') index = Math.min(options.items.length - 1, index + 8);
      else if (key.name === 'return') return finish({ index });
      else if (text === '/' && options.search) return finish({ search: true });
      else return;
      render();
    }
    process.stdin.on('keypress', keypress); process.stdout.on('resize', render); render();
  });
}
export async function continueMenu() { await prompt('Enter — вернуться в меню'); }
export function progressBar() {
  const started = Date.now(); let last = 0, firstDone = null, firstAt = null;
  return (done, total) => {
    const now = Date.now(); if (now - last < 120 && done !== total) return; last = now;
    if (firstDone === null) { firstDone = done; firstAt = now; }
    const rate = (done - firstDone) / Math.max(.1, (now - firstAt) / 1000);
    const unit = (total || done) >= 1e9 ? 1e9 : 1e6;
    const unitLabel = unit === 1e9 ? 'ГБ' : 'МБ';
    const received = (done / unit).toFixed(2), all = total ? (total / unit).toFixed(2) : '?';
    const ratio = total ? Math.min(1, done / total) : 0;
    const cells = Math.max(8, Math.min(24, width() - 48));
    const bar = '━'.repeat(Math.round(cells * ratio)) + '─'.repeat(cells - Math.round(cells * ratio));
    const message = `${paint(bar, 'accent')}  ${total ? (ratio * 100).toFixed(0) + '%' : ''}  ${received} / ${all} ${unitLabel}  ·  ${(rate / 1e6).toFixed(1)} МБ/с`;
    if (interactiveTerminal) process.stdout.write('\r\x1b[2K  ' + message);
    else if (done === total || now - started < 300) console.log(`  ${received} / ${all} ${unitLabel}`);
  };
}
// A live terminal view shares the existing menu typography and accent colours.
export async function liveScreen(title,read,{onKey=async()=>{},interval=1000,untilDone=false,hint=null}={}){
 let exit=false,paused=false,keyWork=Promise.resolve();const oldRaw=process.stdin.isRaw;
 const keypress=(text,key={})=>{if(key.name==='escape'||text==='q'||key.ctrl&&key.name==='c'){if(!untilDone)exit=true;else keyWork=keyWork.then(()=>onKey('cancel')).catch(e=>note(e.message,'warning'));}else if(text==='p')paused=!paused;else keyWork=keyWork.then(()=>onKey(text)).catch(e=>note(e.message,'warning'));};
 if(interactiveTerminal){readline.emitKeypressEvents(process.stdin);process.stdin.setRawMode(true);process.stdin.resume();process.stdin.on('keypress',keypress);process.stdout.write('\x1b[?25l');}
 try{do{if(!paused){const frame=await read();heading(title);for(const line of frame.lines||[])note(line,line.startsWith('●')?'accent':'text');note(hint||(untilDone?'c / Esc — отменить скачивание; установка ожидает завершения':'p — пауза · q / Esc — назад · s — сохранить JSON · r — сбросить статистику'));if(frame.done)break;}await keyWork;if(!interactiveTerminal&&!untilDone)break;if(!exit)await new Promise(r=>setTimeout(r,interval));}while(!exit);}finally{if(interactiveTerminal){process.stdin.removeListener('keypress',keypress);process.stdin.setRawMode(Boolean(oldRaw));process.stdin.pause();process.stdout.write('\x1b[?25h');}}
}
