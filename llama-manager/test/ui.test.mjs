import test from 'node:test';
import assert from 'node:assert/strict';
import { fit, plain } from '../ui.mjs';

test('menu labels remove terminal control sequences from filenames', () => {
  assert.equal(plain('\x1b[31mBonsai.gguf\x1b[0m\n'), 'Bonsai.gguf ');
});
test('long model names stay inside the terminal column width', () => {
  const result = fit('Ternary-Bonsai-2.5-27B-Uncensored-PTQ1_0.gguf', 30);
  assert.equal(Array.from(result).length, 30); assert.ok(result.endsWith('…'));
});
test('Russian names are truncated by characters and short labels stay unchanged', () => {
  assert.equal(fit('Контекст', 20), 'Контекст'); assert.equal(fit('Настройки', 5), 'Наст…');
});
