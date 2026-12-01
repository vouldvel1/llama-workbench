import test from 'node:test';
import assert from 'node:assert/strict';
import { Tracker, normalizeSlot, parseMetrics, parseLogLine } from '../core.mjs';
const slot = (n, busy = true, task = 10) => ({ id: 0, id_task: task, n_ctx: 4096, n_prompt_tokens: 100 + n, n_prompt_tokens_processed: 100, n_prompt_tokens_cache: 0, is_processing: busy, next_token: [{ n_decoded: n }] });
test('live speed is a wall-time token delta; idle is excluded', () => {
  const tracker = new Tracker(); tracker.setEpoch('server-1');
  tracker.updateSlots([slot(1)], 1000); tracker.updateSlots([slot(16)], 2000);
  assert.equal(tracker.current, null);
  tracker.updateSlots([slot(31)], 3000); assert.equal(tracker.current, 15);
  tracker.updateSlots([slot(46)], 4000); assert.equal(tracker.minimum, 15); assert.equal(tracker.maximum, 15);
  tracker.updateSlots([slot(50, false)], 5000); assert.equal(tracker.current, null); assert.equal(tracker.minimum, 15);
  assert.equal(tracker.history.length, 1); assert.equal(tracker.history[0].generated, 50);
});
test('new requests and server restarts do not create counter spikes', () => {
  const tracker = new Tracker(); tracker.setEpoch('one');
  tracker.updateSlots([slot(100)], 1000); tracker.updateSlots([slot(130)], 3000);
  tracker.updateSlots([slot(1, true, 11)], 4000); assert.equal(tracker.current, null);
  tracker.setEpoch('two'); tracker.updateSlots([slot(1, true, 1)], 5000); assert.equal(tracker.current, null);
});
test('long gaps discard stale samples', () => {
  const tracker = new Tracker(); tracker.updateSlots([slot(1)], 1000);
  tracker.updateSlots([slot(300)], 12000); assert.equal(tracker.current, null); assert.equal(tracker.maximum, null);
});
test('metrics counters are converted to deltas, not treated as live speed', () => {
  const tracker = new Tracker();
  tracker.updateMetrics({ tokens_predicted_total: 1000, tokens_predicted_seconds_total: 100 });
  tracker.updateMetrics({ tokens_predicted_total: 1200, tokens_predicted_seconds_total: 110 });
  assert.equal(tracker.lastAverage, 20); assert.equal(tracker.current, null);
  tracker.updateMetrics({ tokens_predicted_total: 0, tokens_predicted_seconds_total: 0 }); assert.equal(tracker.lastAverage, 20);
});
test('Prometheus comments and nonfinite numbers are ignored', () => {
  const metrics = parseMetrics('# comment\nllamacpp:tokens_predicted_total 125\nllamacpp:prompt_seconds_total 1.5e+1\ninvalid NaN');
  assert.deepEqual(metrics, { tokens_predicted_total: 125, prompt_seconds_total: 15 });
});
test('context uses actual slot counters, not the configured maximum', () => {
  const s = normalizeSlot(slot(64)); assert.equal(s.capacity, 4096); assert.equal(s.used, 164); assert.equal(s.generated, 64);
});
test('log parser separates prefill from generation and records final timing', () => {
  const prompt = parseLogLine('1.55 I slot print_timing: id 0 | task 123 | prompt eval time = 101078.41 ms / 2303 tokens (43.89 ms per token, 22.78 tokens per second)');
  const generation = parseLogLine('1.55 I slot print_timing: id 0 | task 123 | eval time = 7991.91 ms / 118 tokens (68.31 ms per token, 14.64 tokens per second)');
  assert.equal(prompt.kind, 'prompt'); assert.equal(prompt.prefill, 22.78);
  assert.equal(generation.kind, 'generation'); assert.equal(generation.average, 14.64);
});
test('exact log averages replace observed estimates', () => {
  const tracker = new Tracker(); tracker.updateSlots([slot(1)], 1000); tracker.updateSlots([slot(30)], 3000); tracker.updateSlots([slot(40, false)], 4000);
  tracker.recordLogTiming({ task: 10, slot: 0, endedAt: 4200, average: 14.5, prefill: 80 });
  assert.equal(tracker.history.length, 1); assert.equal(tracker.history[0].average, 14.5); assert.equal(tracker.history[0].estimated, false);
});
test('a log arriving before the idle poll does not duplicate a request', () => {
  const tracker = new Tracker(); tracker.setEpoch('one');
  tracker.updateSlots([slot(1)], 1000); tracker.updateSlots([slot(30)], 3000);
  tracker.recordLogTiming({ task: 10, slot: 0, endedAt: 3900, average: 14.5, prefill: 80 });
  tracker.updateSlots([slot(40, false)], 4000);
  assert.equal(tracker.history.length, 1); assert.equal(tracker.history[0].average, 14.5);
});
test('versions resetting stats on release retain the last observed counters', () => {
  const tracker = new Tracker(); tracker.setEpoch('one');
  tracker.updateSlots([slot(1)], 1000); tracker.updateSlots([slot(30)], 3000);
  tracker.updateSlots([{ ...slot(0, false), n_prompt_tokens_processed: 0 }], 4000);
  assert.equal(tracker.history.length, 1); assert.equal(tracker.history[0].generated, 30);
  assert.equal(tracker.history[0].tokensEstimated, true);
  tracker.recordLogTiming({ task: 10, slot: 0, endedAt: 4100, average: 14.5, prefill: 80, generated: 40 });
  assert.equal(tracker.history[0].generated, 40); assert.equal(tracker.history[0].tokensEstimated, false);
});

test('all-client cumulative usage is available on first scrape and independent of live generation', () => {
  const t = new Tracker(); t.setEpoch('one');
  t.updateMetrics({prompt_tokens_total: 8192, prompt_tokens_cached_total: 500, tokens_predicted_total: 30}, 1000);
  assert.deepEqual(t.usage, {input:8192,cached:500,generated:30,updatedAt:1000});
  assert.equal(t.current,null);
  t.setEpoch('two'); assert.equal(t.usage.input,null);
});
test('prefill throughput updates before any generation is completed', () => {
  const t = new Tracker();
  t.updateMetrics({prompt_tokens_total:0,prompt_seconds_total:0,tokens_predicted_total:0,tokens_predicted_seconds_total:0});
  t.updateMetrics({prompt_tokens_total:2048,prompt_seconds_total:80,tokens_predicted_total:0,tokens_predicted_seconds_total:0});
  assert.equal(t.prefill,25.6); assert.equal(t.minimum,null);
});
test('intermediate OpenCode or web prefill progress includes processed tokens', () => {
  const entry = parseLogLine('1.48.592.227 I slot print_timing: id 0 | task 45 | prompt processing, n_tokens = 2048, progress = 0.24, t = 78.78 s / 26.00 tokens per second');
  assert.deepEqual(entry,{slot:0,task:45,kind:'progress',input:2048,progress:0.24,prefill:26});
});
