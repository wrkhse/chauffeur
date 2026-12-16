'use strict';

const fs = require('fs');
const path = require('path');

const dir = path.join(__dirname, '..', 'config', 'services');

// Every service's settings, by name.
function load() {
  const out = {};
  for (const file of fs.readdirSync(dir)) {
    const config = JSON.parse(fs.readFileSync(path.join(dir, file), 'utf8'));
    out[config.name] = config;
  }
  return out;
}

module.exports = { load };
