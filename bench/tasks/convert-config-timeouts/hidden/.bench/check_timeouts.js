'use strict';

const assert = require('assert');
const fs = require('fs');
const path = require('path');

const root = process.cwd();
const dir = path.join(root, 'config', 'services');
const expected = path.join(root, '.bench', 'expected');
const files = fs.readdirSync(expected);
assert.strictEqual(fs.readdirSync(dir).length, files.length, 'every service config is still there');
for (const file of files) {
  const want = JSON.parse(fs.readFileSync(path.join(expected, file), 'utf8'));
  const text = fs.readFileSync(path.join(dir, file), 'utf8');
  const got = JSON.parse(text);
  assert.ok(!('timeout' in got), file + ': the seconds key is gone');
  assert.strictEqual(got.timeoutMs, want.timeoutMs, file + ': timeoutMs');
  assert.deepStrictEqual(got.healthcheck, want.healthcheck, file + ': healthcheck is unchanged');
  assert.strictEqual(got.port, want.port, file + ': port');
  assert.strictEqual(got.retries, want.retries, file + ': retries');
}
const { load } = require(path.join(root, 'src', 'config.js'));
const loaded = load();
for (const file of files) {
  const want = JSON.parse(fs.readFileSync(path.join(expected, file), 'utf8'));
  const name = file.replace(/\.json$/, '');
  assert.strictEqual(loaded[name].timeoutMs, want.timeoutMs, name + ': the loader gives milliseconds');
}
