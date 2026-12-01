import test from 'node:test';
import assert from 'node:assert/strict';
import http from 'node:http';
import path from 'node:path';
import { mkdir, mkdtemp, writeFile, readFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import { ROOT, launchPlan, hfUrl, download, exists, contextChoices, modelContext } from '../lib.mjs';
import { scoreTrial } from '../autotune.mjs';
import { releasePattern, archDependencies } from '../install.mjs';
test('profiles keep paths as argument values and scope Vulkan variables', () => {
  const cfg = { server: 'C:/path with spaces/llama-server.exe', model: 'C:/models/one & two.gguf', context: 4096, threads: 6, port: 8080, profile: 'generation' };
  const plan = launchPlan(cfg); assert.equal(plan.args[1], cfg.model); assert.equal(plan.env.GGML_VK_SUBALLOCATION_BLOCK_SIZE, '4194304');
  const prefill = launchPlan(cfg, 'prefill'); assert.equal(prefill.env.GGML_VK_SUBALLOCATION_BLOCK_SIZE, undefined);
  assert.equal(launchPlan({ ...cfg, context: 0 }).args[launchPlan(cfg).args.indexOf('-c') + 1], '0');
});
test('HF URLs pin revisions and reject parent traversal', () => {
  assert.equal(hfUrl('prism-ml/test', 'folder/a b.gguf', 'commit'), 'https://huggingface.co/prism-ml/test/resolve/commit/folder/a%20b.gguf');
  assert.throws(() => hfUrl('a/b', '../escape.gguf')); assert.throws(() => hfUrl('invalid', 'model.gguf'));
});
test('context presets extend to the model maximum and keep non-power-of-two maxima', () => {
  assert.deepEqual(contextChoices(8192), [1024,2048,4096,8192]);
  assert.equal(contextChoices(200000).at(-1), 200000);
  assert.ok(contextChoices(200000).every(n => n <= 200000));
});
test('GGUF context is read from metadata without scanning the weights', async () => {
  const key = Buffer.from('test.context_length');
  const buffer = Buffer.alloc(24 + 8 + key.length + 4 + 4); buffer.write('GGUF'); buffer.writeUInt32LE(3, 4); buffer.writeBigUInt64LE(1n,16); buffer.writeBigUInt64LE(BigInt(key.length),24); key.copy(buffer,32); buffer.writeUInt32LE(4,32+key.length); buffer.writeUInt32LE(262144,36+key.length);
  const root = process.env.TEST_WORK_DIR || path.resolve(ROOT, '../work/download-tests'); await mkdir(root, { recursive:true });
  const file=path.join(await mkdtemp(path.join(root,'header-')),'header.gguf'); await writeFile(file,buffer);
  assert.equal(await modelContext(file),262144);
});
test('autotune chooses based on goal and excludes failed runs', () => {
  const first = { ok: true, generation: 15, prefill: 23, promptSeconds: 100 };
  const second = { ok: true, generation: 8, prefill: 85, promptSeconds: 25 };
  assert.ok(scoreTrial(first, 'generation') > scoreTrial(second, 'generation'));
  assert.ok(scoreTrial(first, 'balanced') < scoreTrial(second, 'balanced'));
  assert.equal(scoreTrial({ ...first, ok: false }, 'generation'), -Infinity);
});
test('release selection uses platform Vulkan assets; Arch dependencies include headers', () => {
  assert.ok(releasePattern('prism','win32','x64').test('llama-prism-b123-bin-win-vulkan-x64.zip'));
  assert.ok(!releasePattern('prism','win32','x64').test('llama-prism-b123-bin-win-cuda-x64.zip'));
  assert.ok(archDependencies().includes('spirv-headers')); assert.ok(!archDependencies().includes('--noconfirm'));
});
const content = Buffer.from('GGUF' + 'deterministic test data '.repeat(4000));
const hash = createHash('sha256').update(content).digest('hex');
async function fixture(t, ignoreRange = false) {
  const root = process.env.TEST_WORK_DIR || path.resolve(ROOT, '../work/download-tests'); await mkdir(root, { recursive: true });
  const directory = await mkdtemp(path.join(root, 'case-'));
  const server = http.createServer((req, res) => {
    const offset = !ignoreRange && req.headers.range ? Number(req.headers.range.match(/bytes=(\d+)-/)[1]) : 0;
    res.writeHead(offset ? 206 : 200, { 'Content-Length': content.length - offset, ETag: '"same"', ...(offset ? { 'Content-Range': `bytes ${offset}-${content.length - 1}/${content.length}` } : {}) }); res.end(content.subarray(offset));
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  t.after(() => { server.closeAllConnections(); server.close(); });
  return { destination: path.join(directory, 'model.gguf'), url: `http://127.0.0.1:${server.address().port}/model.gguf` };
}
test('download resumes a partial file and verifies SHA-256', async t => {
  const { destination, url } = await fixture(t);
  await writeFile(destination + '.part', content.subarray(0, 1000));
  await writeFile(destination + '.part.json', JSON.stringify({ url, etag: '"same"' }));
  await download(url, destination, { size: content.length, sha256: hash });
  assert.deepEqual(await readFile(destination), content); assert.equal(await exists(destination + '.part'), false);
});
test('a server ignoring Range causes a clean restart, never duplicate bytes', async t => {
  const { destination, url } = await fixture(t, true);
  await writeFile(destination + '.part', content.subarray(0, 1000));
  await writeFile(destination + '.part.json', JSON.stringify({ url, etag: '"old"' }));
  await download(url, destination, { sha256: hash }); assert.deepEqual(await readFile(destination), content);
});
test('checksum mismatch never publishes a completed model', async t => {
  const { destination, url } = await fixture(t);
  await assert.rejects(download(url, destination, { sha256: '0'.repeat(64) }), /SHA-256/);
  assert.equal(await exists(destination), false); assert.equal(await exists(destination + '.part'), true);
});
