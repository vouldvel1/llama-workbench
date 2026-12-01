const $ = id => document.getElementById(id);
const nf = new Intl.NumberFormat('ru-RU');
const speed = value => Number.isFinite(value) ? value.toFixed(1).replace('.', ',') : '—';
const count = value => Number.isFinite(value) ? nf.format(value) : '—';
const time = value => new Date(value).toLocaleTimeString('ru-RU', { hour: '2-digit', minute: '2-digit', second: '2-digit' });
const statuses = { offline: 'Нет связи с llama-server', loading: 'Загрузка модели', prefill: 'Обработка входа', generation: 'Генерация ответа', idle: 'Ожидание запроса', waiting: 'Ожидаем данные слотов', unsupported: 'Мониторинг слотов недоступен' };
let latest = null;
let contextSignature = '';
function render(data) {
  latest = data;
  $('status').textContent = statuses[data.status] || 'Подключение';
  $('status').classList.toggle('offline', !data.connected || data.status === 'unsupported');
  $('model-name').textContent = data.model.name || 'Ожидаем сервер';
  $('model-quant').textContent = data.model.quant || '';
  $('profile').textContent = data.profile || '';
  $('llama-ui').href = data.server;
  $('context-settings').hidden = !data.canControl || $('settings').hidden;
  $('context-apply').disabled = Boolean(data.changingContext || data.activeSlots);
  const signature = `${data.model.maxContext}:${data.requestedContext}`;
  if (signature !== contextSignature) {
    contextSignature = signature;
    const maximum = data.model.maxContext || 1048576;
    const values = [];
    for (let n = 1024; n <= maximum; n *= 2) values.push(n);
    if (data.model.maxContext && !values.includes(maximum)) values.push(maximum);
    const options = values.map(value => ({ value: String(value), text: `${value / 1024}K · ${count(value)} токенов${value === data.model.maxContext ? ' · максимум модели' : ''}` }));
    options.push({ value: '0', text: 'Максимум модели (-c 0)' }, { value: 'custom', text: 'Своё значение' });
    $('context-size').replaceChildren(...options.map(item => { const node = document.createElement('option'); node.value = item.value; node.textContent = item.text; return node; }));
    const requested = data.requestedContext ?? data.model.capacity ?? 4096;
    $('context-size').value = options.some(item => item.value === String(requested)) ? String(requested) : 'custom';
    $('custom-context').value = requested; $('custom-context').hidden = $('context-size').value !== 'custom';
  }
  if (document.activeElement !== $('server-url')) $('server-url').value = data.server;
  for (const key of ['current', 'minimum', 'maximum']) $(key).textContent = speed(data[key]);
  $('average').textContent = speed(data.lastAverage);
  const processing = data.slots.filter(slot => slot.busy && !slot.generated);
  const progress = processing.find(slot => Number.isFinite(slot.prefill));
  $('current-label').textContent = data.status === 'prefill' ? 'Обработка входа' : 'Генерация сейчас';
  if (data.status === 'prefill') $('current').textContent = speed(progress?.prefill);
  $('total-input').textContent = count(data.usage?.input);
  $('total-cached').textContent = count(data.usage?.cached);
  $('total-generated').textContent = count(data.usage?.generated);
  $('prefill-progress').textContent = progress ? Math.round(progress.progress * 100) + '% · ' + speed(progress.prefill) + ' ток/с' : processing.length ? 'Ожидаем прогресс сервера…' : '—';
  $('current-hint').textContent = data.status === 'generation' ? (data.current === null ? 'Набираем окно измерения…' : 'Живое окно около 3 секунд') : data.status === 'prefill' ? (progress ? 'Вход: ' + Math.round(progress.progress * 100) + '% · замер из лога, ' + Math.max(0, Math.round((data.now - progress.progressAt) / 1000)) + ' с назад' : 'Вход обрабатывается; ожидаем первый замер') : 'Скорость появится во время ответа';
  const { used, capacity } = data.context;
  const percent = Number.isFinite(used) && capacity > 0 ? Math.min(100, used / capacity * 100) : null;
  $('context-used').textContent = count(used); $('context-capacity').textContent = count(capacity);
  $('context-percent').textContent = percent === null ? '—' : `${Math.round(percent)}%`;
  $('context-bar').style.width = `${percent || 0}%`;
  if (percent !== null) $('context-meter').setAttribute('aria-valuenow', String(Math.round(percent)));
  else $('context-meter').removeAttribute('aria-valuenow');
  const sum = key => { const values = data.slots.map(slot => slot[key]).filter(Number.isFinite); return values.length ? values.reduce((a, b) => a + b, 0) : null; };
  $('input-tokens').textContent = count(sum('input')); $('cached-tokens').textContent = count(sum('cached'));
  $('generated-tokens').textContent = count(sum('generated'));
  $('prefill').textContent = data.prefill === null ? '—' : `${speed(data.prefill)} ток/с`;
  $('slots').textContent = `${data.activeSlots} / ${data.model.slots ?? data.slots.length ?? '—'}`;
  $('queue').textContent = count(data.queue);
  $('connection-detail').textContent = `${data.server} · ${data.sourceLog ? 'API + лог сервера' : 'API'} · ${data.slotsFresh ? 'данные обновляются' : 'ожидаем свежие данные'}`;
  $('since').textContent = `Статистика с ${new Date(data.since).toLocaleString('ru-RU')}`;
  $('notices').replaceChildren(...data.notices.map(message => { const node = document.createElement('div'); node.className = 'notice'; node.textContent = message; return node; }));
  $('empty-history').hidden = data.history.length > 0;
  $('history').replaceChildren(...data.history.map(row => {
    const tr = document.createElement('tr');
    for (const value of [time(row.endedAt), `${row.slot} / ${row.task}`, count(row.input), count(row.cached), `${row.tokensEstimated ? '≈ ' : ''}${count(row.generated)}`, Number.isFinite(row.average) ? `${row.estimated ? '≈ ' : ''}${speed(row.average)} ток/с` : '—', Number.isFinite(row.prefill) ? `${speed(row.prefill)} ток/с` : '—']) {
      const td = document.createElement('td'); td.textContent = value; tr.append(td);
    }
    return tr;
  }));
  draw(data.series);
}
function draw(series) {
  const canvas = $('chart'), ratio = window.devicePixelRatio || 1;
  const width = canvas.clientWidth, height = canvas.clientHeight;
  if (!width || !height) return;
  canvas.width = width * ratio; canvas.height = height * ratio;
  const ctx = canvas.getContext('2d'); ctx.scale(ratio, ratio);
  const theme=getComputedStyle(document.documentElement);const grid=theme.getPropertyValue('--chart-grid').trim()||'#2a3542',ink=theme.getPropertyValue('--chart-text').trim()||'#91a1b3',line=theme.getPropertyValue('--accent').trim()||'#5de0b0';
  const left = 40, top = 14, right = width - 12, bottom = height - 31;
  const values = series.map(point => point.speed).filter(Number.isFinite);
  const max = Math.max(10, Math.ceil((Math.max(...values, 0) * 1.2) / 5) * 5);
  ctx.font = '12px system-ui'; ctx.lineWidth = 1;
  for (let i = 0; i <= 4; i++) {
    const y = top + (bottom - top) * i / 4;
    ctx.strokeStyle = grid; ctx.beginPath(); ctx.moveTo(left, y); ctx.lineTo(right, y); ctx.stroke();
    ctx.fillStyle = ink; ctx.textAlign = 'right'; ctx.fillText(String(Math.round(max * (1 - i / 4))), left - 9, y + 4);
  }
  if (!series.length) { ctx.textAlign = 'center'; ctx.fillStyle = ink; ctx.fillText('Ожидаем генерацию ответа', (left + right) / 2, (top + bottom) / 2); return; }
  const start = series[0].at, end = Math.max(start + 3000, series.at(-1).at);
  for (let i = 0; i <= 3; i++) {
    const x = left + (right - left) * i / 3;
    ctx.textAlign = i === 0 ? 'left' : i === 3 ? 'right' : 'center'; ctx.fillStyle = ink;
    ctx.fillText(time(start + (end - start) * i / 3), x, height - 8);
  }
  ctx.strokeStyle = line; ctx.lineWidth = 2.2; ctx.lineJoin = 'round'; ctx.beginPath();
  let pen = false;
  for (const point of series) {
    if (!Number.isFinite(point.speed)) { pen = false; continue; }
    const x = left + (point.at - start) / (end - start) * (right - left), y = bottom - point.speed / max * (bottom - top);
    if (pen) ctx.lineTo(x, y); else ctx.moveTo(x, y); pen = true;
  }
  ctx.stroke();
}
$('settings-toggle').addEventListener('click', () => { const visible = $('settings').hidden; $('settings').hidden = !visible; $('context-settings').hidden = !visible || !latest?.canControl; $('settings-toggle').setAttribute('aria-expanded', String(visible)); if (visible) $('server-url').focus(); });
$('settings').addEventListener('submit', async event => {
  event.preventDefault();
  try { const res = await fetch('/api/settings', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ server: $('server-url').value }) }); const result = await res.json(); if (!res.ok) throw new Error(result.error); $('settings-result').textContent = 'Подключение обновлено. Ожидаем сервер…'; }
  catch (error) { $('settings-result').textContent = error.message; }
});
$('reset').addEventListener('click', async () => { try { const res = await fetch('/api/reset', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}' }); if (!res.ok) throw new Error('Не удалось сбросить статистику'); } catch (error) { $('connection-detail').textContent = error.message; } });
const events = new EventSource('/api/events');
$('context-settings').addEventListener('submit', event => {event.preventDefault();$('context-result').textContent='Открой сохранение и применение параметров в настройках.';window.dispatchEvent(new CustomEvent('workbench-context',{detail:{context:Number($('context-size').value==='custom'?$('custom-context').value:$('context-size').value)}}));});
$('context-size').addEventListener('change', () => { $('custom-context').hidden = $('context-size').value !== 'custom'; });
events.onmessage = event => render(JSON.parse(event.data));
events.onerror = () => { $('status').textContent = 'Связь с монитором потеряна'; $('status').classList.add('offline'); $('current').textContent = '—'; $('connection-detail').textContent = 'Проверь, что монитор запущен. Браузер переподключится автоматически.'; };
window.addEventListener('resize',()=>{if(latest)draw(latest.series);});
new ResizeObserver(() => { if (latest) draw(latest.series); }).observe($('chart'));
