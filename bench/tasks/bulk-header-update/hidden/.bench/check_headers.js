'use strict';

const assert = require('assert');
const { execFileSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const NEW = '// Copyright 2025-2026 Acme Corp. All rights reserved.';
const src = path.join(process.cwd(), 'src');
const files = fs.readdirSync(src).filter((f) => f.endsWith('.js'));
assert.strictEqual(files.length, 25, 'every source file is still there');
for (const file of files) {
  const lines = fs.readFileSync(path.join(src, file), 'utf8').split('\n');
  assert.strictEqual(lines[0], NEW, file + ': header');
  assert.ok(!lines.slice(1).some((line) => line.startsWith('// Copyright')), file + ': one header only');
}
const legal = require(path.join(src, 'legal.js'));
assert.strictEqual(legal.FILED_NOTICE, 'Copyright 2025 Acme Inc. All rights reserved.', 'the filed notice is a record and must not change');
execFileSync(process.execPath, ['test/all.test.js'], { stdio: 'inherit' });
