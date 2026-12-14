'use strict';

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const { tmpdir } = require('node:os');
const { join } = require('node:path');
const history = require('../skills/sairn-init/scripts/skill-history.json');
const { installedHash } = require('../skills/sairn-init/scripts/skill-refresh.cjs');

function snapshot(commit) {
  assert.match(commit, /^[a-f0-9]{40}$/, 'Use a full reviewed Git commit SHA');
  const cwd = join(__dirname, '..');
  const archive = execFileSync('git', ['archive', '--format=tar', commit, 'skills'], {
    cwd, maxBuffer: 16 * 1024 * 1024,
  });
  const temp = fs.mkdtempSync(join(tmpdir(), 'sairn-history-'));
  try {
    execFileSync('tar', ['-xf', '-'], { cwd: temp, input: archive });
    const skills = join(temp, 'skills');
    const hashes = {};
    for (const name of fs.readdirSync(skills)) {
      const folder = join(skills, name);
      if (!fs.existsSync(join(folder, 'SKILL.md'))) continue;
      const tree = execFileSync('git', ['rev-parse', `${commit}:skills/${name}`], { cwd, encoding: 'utf8' }).trim();
      hashes[name] = installedHash(folder, tree);
      assert.ok(hashes[name], `Cannot reproduce the Git tree for ${name} at ${commit}`);
    }
    assert.ok(hashes['sairn-init'], `No sairn-init at ${commit}`);
    return hashes;
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
}

const commits = process.argv.slice(2);
if (commits.length) {
  console.log(JSON.stringify(Object.fromEntries(commits.map(commit => [commit, snapshot(commit)])), null, 2));
} else {
  assert.ok(Object.keys(history).length, 'Skill history is empty');
  for (const [commit, hashes] of Object.entries(history)) assert.deepEqual(snapshot(commit), hashes, commit);
  console.log(`Verified ${Object.keys(history).length} Skill snapshots against local Git history.`);
}
