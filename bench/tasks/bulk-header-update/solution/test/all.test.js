'use strict';

const assert = require('assert');
const fs = require('fs');
const path = require('path');

const src = path.join(__dirname, '..', 'src');
for (const file of fs.readdirSync(src)) {
  const mod = require(path.join(src, file));
  assert.ok(Object.keys(mod).length > 0, file);
}
console.log('ok');
