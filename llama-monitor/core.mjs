export function number(value) {
  if (value === null || value === undefined || value === '') return null;
  const parsed = Number(value);
  return Number.isFinite(parsed) ? parsed : null;
}

export function parseMetrics(text) {
  const values = {};
  for (const line of text.split('\n')) {
    const match = line.match(/^([\w:]+)(?:\{[^}]*\})?\s+([-+\d.eE]+)(?:\s|$)/);
    if (match && number(match[2]) !== null) values[match[1].replace(/^llamacpp:/, '')] = Number(match[2]);
  }
  return values;
}

export function normalizeSlot(raw) {
  const next = Array.isArray(raw.next_token) ? raw.next_token[0] : raw.next_token;
  return {
    id: raw.id, task: raw.id_task ?? null, busy: Boolean(raw.is_processing),
    capacity: number(raw.n_ctx), used: number(raw.n_prompt_tokens),
    input: number(raw.n_prompt_tokens_processed), cached: number(raw.n_prompt_tokens_cache),
    generated: number(next?.n_decoded), remaining: number(next?.n_remain),
  };
}

// Measure counters over elapsed wall time, never cumulative averages from /metrics.
export class Tracker {
  constructor(saved = {}) {
    this.minimum = number(saved.minimum); this.maximum = number(saved.maximum);
    this.history = Array.isArray(saved.history) ? saved.history.slice(-50) : [];
    this.since = number(saved.since) ?? Date.now();
    this.series = []; this.tasks = new Map(); this.previousMetrics = null;
    this.epoch = saved.epoch ?? null; this.current = null; this.lastAverage = null;
    this.prefill = null; this.lastSlotsAt = null;
    this.usage = { input: null, cached: null, generated: null, updatedAt: null };
  }
  reset() {
    this.minimum = this.maximum = null; this.history = []; this.series = [];
    this.since = Date.now(); this.previousMetrics = null;
    for (const task of this.tasks.values()) task.points = [];
  }
  setEpoch(epoch) {
    if (this.epoch !== null && this.epoch !== epoch) {
      this.tasks.clear(); this.previousMetrics = null; this.current = null;
      this.lastAverage = null; this.prefill = null;
      this.usage = { input: null, cached: null, generated: null, updatedAt: null };
    }
    this.epoch = epoch;
  }
  updateSlots(rawSlots, at = Date.now()) {
    this.lastSlotsAt = at;
    const slots = rawSlots.map(normalizeSlot);
    const activeRates = [];
    for (const slot of slots) {
      if (slot.task === null) continue;
      const key = `${this.epoch}:${slot.id}:${slot.task}`;
      let task = this.tasks.get(key);
      if (!task) {
        task = { key, id: slot.task, slot: slot.id, start: at, points: [], done: false };
        this.tasks.set(key, task);
        if (this.tasks.size > 100) this.tasks.delete(this.tasks.keys().next().value);
      }
      if (slot.busy || slot.generated > 0) Object.assign(task, { input: slot.input, cached: slot.cached, generated: slot.generated });
      Object.assign(task, { used: slot.used, capacity: slot.capacity });
      if (slot.busy && slot.generated > 0) {
        if (!task.firstGeneration) task.firstGeneration = { at, n: slot.generated };
        const previous = task.points.at(-1);
        if (previous && (slot.generated < previous.n || at - previous.at > 6000)) task.points = [];
        task.points.push({ at, n: slot.generated });
        while (task.points.length > 2 && at - task.points[1].at >= 3000) task.points.shift();
        const first = task.points[0];
        const elapsed = (at - first.at) / 1000;
        if (elapsed >= 1.5 && slot.generated > first.n) activeRates.push((slot.generated - first.n) / elapsed);
      }
      if (!slot.busy && task.generated > 0 && !task.done) {
        task.done = true;
        const observed = task.firstGeneration;
        const average = observed && at - observed.at > 1500 ? (task.generated - observed.n) / ((at - observed.at) / 1000) : null;
        const existing = this.history.find(row => row.epoch === this.epoch && row.task === slot.task && row.slot === slot.id);
        const details = { key, epoch: this.epoch, task: slot.task, slot: slot.id, endedAt: at,
          input: task.input, cached: task.cached, generated: task.generated, used: slot.used,
          capacity: slot.capacity, average, estimated: average !== null, tokensEstimated: slot.generated === 0, prefill: null };
        if (existing) {
          const exact = { average: existing.average, prefill: existing.prefill, estimated: existing.estimated,
            ...(existing.tokensEstimated === false ? { generated: existing.generated, input: existing.input, cached: existing.cached, tokensEstimated: false } : {}) };
          Object.assign(existing, details, exact);
        }
        else this.history.unshift(details);
        this.history = this.history.slice(0, 50);
      }
    }
    this.current = activeRates.length ? activeRates.reduce((a, b) => a + b, 0) : null;
    if (this.current !== null && this.current > 0) {
      this.minimum = this.minimum === null ? this.current : Math.min(this.minimum, this.current);
      this.maximum = this.maximum === null ? this.current : Math.max(this.maximum, this.current);
    }
    this.series.push({ at, speed: this.current }); this.series = this.series.slice(-240);
    return slots;
  }
  updateMetrics(metrics, at = Date.now()) {
    const previous = this.previousMetrics;
    const tokens = number(metrics.tokens_predicted_total);
    const seconds = number(metrics.tokens_predicted_seconds_total);
    const prompt = number(metrics.prompt_tokens_total);
    const promptSeconds = number(metrics.prompt_seconds_total);
    this.usage = { input: prompt, cached: number(metrics.prompt_tokens_cached_total), generated: tokens, updatedAt: at };
    if (previous && prompt > previous.prompt && promptSeconds > previous.promptSeconds) {
      this.prefill = (prompt - previous.prompt) / (promptSeconds - previous.promptSeconds);
    }
    if (previous && tokens !== null && seconds !== null && previous.tokens !== null && previous.seconds !== null) {
      const delta = tokens - previous.tokens, duration = seconds - previous.seconds;
      if (delta > 1 && duration > 0) {
        this.lastAverage = delta / duration;
        const pDelta = prompt - previous.prompt, pDuration = promptSeconds - previous.promptSeconds;
        if (pDelta > 0 && pDuration > 0) this.prefill = pDelta / pDuration;
      }
    }
    this.previousMetrics = { tokens, seconds, prompt, promptSeconds, at };
  }
  recordLogTiming(entry) {
    const observed = this.tasks.get(`${this.epoch}:${entry.slot}:${entry.task}`);
    entry = { cached: observed?.cached ?? null, ...entry, tokensEstimated: false };
    let row = this.history.find(item => item.epoch === this.epoch && item.task === entry.task && item.slot === entry.slot && Math.abs(item.endedAt - entry.endedAt) < 15000);
    if (!row) {
      row = { ...entry, epoch: this.epoch, key: `log:${this.epoch}:${entry.slot}:${entry.task}:${entry.endedAt}` };
      this.history.unshift(row); this.history = this.history.slice(0, 50);
    } else Object.assign(row, entry);
    row.estimated = false;
    if (entry.average > 0) this.lastAverage = entry.average;
    if (entry.prefill > 0) this.prefill = entry.prefill;
  }
  save() { return { minimum: this.minimum, maximum: this.maximum, history: this.history, since: this.since, epoch: this.epoch }; }
}

export function parseLogLine(line) {
  const id = line.match(/id\s+(\d+)\s*\|\s*task\s+(-?\d+)/);
  if (!id) return null;
  const base = { slot: +id[1], task: +id[2] };
  if (/launch_slot_/.test(line)) return { ...base, kind: 'start' };
  let match = line.match(/prompt eval time\s*=\s*([\d.]+) ms\s*\/\s*(\d+) tokens.*?,\s*([\d.]+) tokens per second/);
  if (match) return { ...base, kind: 'prompt', ms: +match[1], input: +match[2], prefill: +match[3] };
  match = line.match(/\|.*?\beval time\s*=\s*([\d.]+) ms\s*\/\s*(\d+) tokens.*?,\s*([\d.]+) tokens per second/);
  if (match) return { ...base, kind: 'generation', ms: +match[1], generated: +match[2], average: +match[3] };
  match = line.match(/n_tokens\s*=\s*(\d+),\s*progress\s*=\s*([\d.]+).*?\/\s*([\d.]+) tokens per second/);
  if (match) return { ...base, kind: 'progress', input: +match[1], progress: +match[2], prefill: +match[3] };
  match = line.match(/stop processing:\s*n_tokens\s*=\s*(\d+)/);
  if (match) return { ...base, kind: 'end', used: +match[1] };
  return null;
}
