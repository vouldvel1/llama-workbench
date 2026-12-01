import path from 'node:path';
import { stat } from 'node:fs/promises';
import { DATA, PRESETS, saveJson, readJson, startServer, stopServer, serverRequest, pause, configurationFingerprint } from './lib.mjs';

export function scoreTrial(trial, goal) {
  if (!trial.ok || trial.diagnostic || !(trial.generation > 0) || !(trial.prefill > 0)) return -Infinity;
  if (goal === 'generation') return trial.generation;
  if (goal === 'prefill') return trial.prefill;
  return -(trial.promptSeconds + 128 / trial.generation);
}
export async function tune(cfg, { goal = 'balanced', extended = false, log = console.log } = {}) {
  const key = await configurationFingerprint(cfg);
  cfg = { ...cfg, launch: Object.fromEntries(Object.entries(cfg.launch||{}).filter(([key])=>['gpuLayers','parallel','extraArgs'].includes(key))) };
  const directory = path.join(DATA, 'autotune', new Date().toISOString().replace(/[:.]/g, '-'));
  await saveJson(path.join(directory, 'before.json'), cfg);
  const candidates = [{ profile: 'prefill', name: 'Стандартные блоки' }, { profile: 'generation', name: 'Блоки 4 МиБ' }];
  if (extended) candidates.push({ profile: 'generation', name: '4 МиБ / microbatch 64', override: { ub: 64 } }, { profile: 'generation', name: '64 МиБ', override: { env: { ...PRESETS.generation.env, GGML_VK_SUBALLOCATION_BLOCK_SIZE: '67108864' } } });
  if (extended) candidates.push(
    { profile: 'compatible', name: 'Диагностика: FP16 KV / FA ON', diagnostic: true, override: { fa: 'on', batch: 2048 } },
    { profile: 'compatible', name: 'Диагностика: FP16 KV / FA OFF', diagnostic: true, override: { fa: 'off', batch: 2048 } },
  );
  if (cfg.backend === 'cuda' || cfg.backend === 'cpu' || ['universal','cpu'].includes(cfg.profile)) {
    candidates.splice(0,candidates.length, ...[64,128,256].map(ub=>({profile:cfg.backend==='cpu'?'cpu':'universal',name:'Microbatch '+ub,override:{ub,batch:512}})));
  }
  const trials = [];
  let winner;
  try {
    for (const candidate of candidates) {
      log(`\n${candidate.name}: загрузка модели…`);
      const trial = { ...candidate, ok: false };
      try {
        await startServer(cfg, candidate.profile, candidate.override);
        // Tokenize once per fresh server, so the exact full prompt is verified.
        const prompt = 'The quick brown fox jumps over the lazy dog. '.repeat(extended ? 170 : 35);
        const tokenized = await serverRequest(cfg, '/tokenize', { content: prompt, add_special: true });
        const samples = [];
        for (let i = 0; i < 2; i++) {
          const response = await serverRequest(cfg, '/completion', { prompt, n_predict: 64, ignore_eos: true, cache_prompt: false, temperature: 0, seed: 1234, stream: false });
          await saveJson(path.join(directory, `${candidate.profile}-${trials.length}-${i}.json`), response);
          const t = response.timings;
          if (t.cache_n !== 0 || t.predicted_n !== 64 || Math.abs(t.prompt_n - tokenized.tokens.length) > 1 || response.truncated) throw new Error('Неполный замер, кешированный вход или неверное число токенов.');
          if (!Number.isFinite(t.predicted_per_second) || t.predicted_per_second <= 0) throw new Error('Нет валидной скорости генерации.');
          samples.push(t);
          log(`  ${i === 0 ? 'Первый' : 'Повторный'}: prefill ${t.prompt_per_second.toFixed(1)}, генерация ${t.predicted_per_second.toFixed(1)} ток/с`);
        }
        Object.assign(trial, { ok: true, generation: Math.min(...samples.map(t => t.predicted_per_second)), prefill: samples.reduce((sum, t) => sum + t.prompt_per_second, 0) / samples.length, promptSeconds: samples.reduce((sum, t) => sum + t.prompt_ms / 1000, 0) / samples.length, samples });
      } catch (error) { trial.error = error.message; log(`  Не подходит: ${error.message}`); }
      finally { await stopServer(); await pause(250); }
      trials.push(trial);
      await saveJson(path.join(directory, 'results.json'), { goal, extended, model: cfg.model, key, trials });
    }
    winner = trials.filter(trial => trial.ok && !trial.diagnostic).sort((a, b) => scoreTrial(b, goal) - scoreTrial(a, goal))[0];
    if (!winner) throw new Error('Ни один профиль не прошёл проверки. Предыдущий режим восстановлен.');
    log(`\nПроверка обычного ответа: ${winner.name}`);
    await startServer(cfg, winner.profile, winner.override);
    const check = await serverRequest(cfg, '/v1/chat/completions', { messages: [{ role: 'user', content: 'Explain in three short sentences why memory matters for local language models.' }], max_tokens: 96, temperature: 0, stream: false, chat_template_kwargs: { enable_thinking: false } });
    await saveJson(path.join(directory, 'chat-check.json'), check);
    if (!check.choices?.[0]?.message?.content?.trim()) throw new Error('Выбранный режим не дал текстового ответа.');
    const record = { key, goal, model: cfg.model, context: cfg.context, selectedAt: new Date().toISOString(), profile: winner.profile, override: winner.override || {}, name: winner.name, results: directory, trials };
    await saveJson(path.join(DATA, 'best-profile.json'), record);
    await saveJson(path.join(DATA, 'profiles', key + '.json'), record);
    return record;
  } catch (error) {
    await stopServer();
    try { await startServer(cfg, cfg.profile); } catch (restore) { log(`Восстановление не удалось: ${restore.message}`); }
    throw error;
  }
}
