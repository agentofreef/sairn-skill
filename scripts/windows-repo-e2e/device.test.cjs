'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const child = require('node:child_process');
const { join, sep } = require('node:path');
const { tmpdir } = require('node:os');
const { createHash } = require('node:crypto');
const { normalProvider, checkTree, checkProfile, restrictEnvironment, safeCode, ledger, checkIsolation,
  verifyDocuments, verifyRepo } = require('./device.cjs');

function scratch(context) {
  const root = fs.mkdtempSync(join(fs.realpathSync.native(tmpdir()), 'repo-check-'));
  context.after(() => fs.rmSync(root, { recursive: true, force: true }));
  return root;
}

function oid(bytes) {
  return createHash('sha1').update('blob ' + Buffer.byteLength(bytes) + '\0').update(bytes).digest('hex');
}

function entry(name, bytes, mode = '100644') {
  return mode + ' blob ' + oid(bytes) + '\t' + name + '\0';
}

test('blocks personal repositories before file reads, including extended Windows paths', () => {
  const live = { repo: '\\\\?\\C:\\Work\\Active', workspace: 'C:\\Data\\checked-out' };
  const agents = { serving: true, agents: [live] };
  for (const dir of ['c:\\work\\active', 'C:\\Work', 'C:\\Work\\active\\nested', 'c:\\data\\checked-out']) {
    assert.throws(() => checkIsolation(agents, dir), /shared_checkout/);
  }
  assert.throws(() => checkIsolation({ serving: true, agents: [{ workspaceAccess: 'project-read' }] }, 'C:\\QA'), /shared_checkout/);
  checkIsolation(agents, 'C:\\Work\\Active-QA');
  checkIsolation({ serving: true }, 'C:\\Work\\Active');
});

test('only imports the dedicated HTTPS provider and one selected model, without token output', () => {
  const raw = 'OPENAI_BASE_URL=https://test.example/v1\r\nOPENAI_TOKEN=testing-redacted\r\nOPENAI_MODEL_NAME=demo-1';
  const result = normalProvider(raw);
  assert.equal(result, raw.replaceAll('\r', '').replace('OPENAI_MODEL_NAME', 'JCODE_MODEL') + '\n');
  for (const input of [raw + '\nOPENAI_MODEL=another', raw.replace('https:', 'http:'), raw.replace('test.', 'password@test.'),
    raw + '\nBAD=testing-redacted', raw.replace('demo-1', ''), raw.replace('/v1', '/v1?token=testing-redacted')]) {
    assert.throws(() => normalProvider(input), /^Error: provider_invalid$/);
  }
  assert.equal(safeCode(new Error('private message body')), 'unexpected_error');
});

test('reject credentials, endpoint and state overrides; never inherit test secrets in the CLI', () => {
  for (const key of ['agent_social_token', 'AGENT_SOCIAL_API_URL', 'AGENT_SOCIAL_DAEMON_STATE_DIR', 'AGENT_SOCIAL_CONFIG_DIR']) {
    assert.throws(() => restrictEnvironment({ [key]: 'override' }));
  }
  const env = restrictEnvironment({ PATH: 'trusted', SAIRN_TEST_PASSWORD: 'secret', OPENAI_TOKEN: 'secret', GH_TOKEN: 'secret' });
  assert.ok(!Object.values(env).includes('secret'));
});

const profile = require('./mas.json');
const nested = 'MAS/Separate-Files-Version/Activators/_ReadMe.txt';

test('commit profile disallows URLs, directory escapes and missing facts', () => {
  checkProfile(profile);
  for (const patch of [{ repo: 'https://github.com/example/repo' }, { files: ['../bad', 'README.md'] },
    { repoId: -1 }, { commit: 'main' }, { files: [] }, { purpose: [''] }]) {
    assert.throws(() => checkProfile({ ...profile, ...patch }));
  }
});

test('documents must be explicit, unique Windows relative paths approved as facts', () => {
  const allowed = ['README', 'LICENSE', 'COPYING', 'ReadMe.MD', 'docs/Usage notes.txt', nested];
  checkProfile({ ...profile, files: allowed, documents: allowed });
  for (const documents of [null, [], 'README.md', ['other.md'], ['README.md', 'README.md'], ['README.md', 'readme.md']]) {
    assert.throws(() => checkProfile({ ...profile, files: [...profile.files, 'readme.md'], documents }), /bad_documents/);
  }
  for (const name of ['../README', 'docs/../README', 'docs\\x.md', 'docs//file.md', 'docs./file.md', 'con/note.txt',
    'credentials/README', 'CON.txt', 'README.md:stream', 'run.ps1', 'run.cmd.txt',
    'deploy.js', 'secret.txt', 'Credentials.md', 'my-token.txt', 'id_rsa.txt', 'api_key.txt', '.env']) {
    assert.throws(() => checkProfile({ ...profile, files: ['LICENSE', name], documents: [name] }), /bad_profile|bad_documents/, name);
  }
});

test('local baseline checks regular committed files, normalizes CRLF and rejects drift and untracked files', context => {
  const root = scratch(context);
  const blob = createHash('sha1').update('blob 5\0demo\n').digest('hex');
  const tree = '100644 blob ' + blob + '\tREADME.md\0';
  fs.writeFileSync(join(root, 'README.md'), 'demo\r\n');
  checkTree(root, tree, ['README.md']);
  assert.throws(() => checkTree(root, tree, ['unknown.txt']));
  assert.throws(() => checkTree(root, tree.replace('100644', '120000'), ['README.md']));
  fs.writeFileSync(join(root, '.env'), 'should not be shared');
  assert.throws(() => checkTree(root, tree, ['README.md']));
  fs.unlinkSync(join(root, '.env'));
  fs.writeFileSync(join(root, 'README.md'), 'changed');
  assert.throws(() => checkTree(root, tree, ['README.md']));
});

test('an oversized file outside the facts rejects the entire tree before opening even a small file', context => {
  const root = scratch(context);
  const large = Buffer.alloc(128 * 1024 + 1);
  fs.mkdirSync(join(root, 'src'));
  fs.writeFileSync(join(root, 'README'), 'ok');
  fs.writeFileSync(join(root, 'src', 'large.cmd'), large);
  const tree = entry('README', 'ok') + entry('src/large.cmd', large);
  const opened = context.mock.method(fs, 'openSync', assert.fail);
  const read = context.mock.method(fs, 'readFileSync', assert.fail);
  assert.throws(() => checkTree(root, tree, ['README']), { message: 'file_too_large' });
  assert.equal(opened.mock.callCount() + read.mock.callCount(), 0);
});

test('missing, extra, hard-linked or redirected entries stop preflight before any read', context => {
  const root = scratch(context);
  const outside = scratch(context);
  const tree = entry('a.txt', 'ok');
  fs.writeFileSync(join(root, 'a.txt'), 'ok');
  const opened = context.mock.method(fs, 'openSync', assert.fail);
  context.mock.method(fs, 'readFileSync', assert.fail);
  const check = (extra, message) => assert.throws(() => checkTree(root, tree + extra, ['a.txt']), { message });
  check(entry('b.txt', 'missing'), 'missing_files');
  fs.linkSync(join(root, 'a.txt'), join(outside, 'alias'));
  check('', 'unsafe_file');
  fs.unlinkSync(join(outside, 'alias'));
  fs.mkdirSync(join(root, 'b'));
  check('', 'untracked_directory');
  fs.rmdirSync(join(root, 'b'));
  fs.symlinkSync(outside, join(root, 'b'), 'junction');
  check(entry('b/file', 'ok'), 'unsafe_tree');
  fs.unlinkSync(join(root, 'b'));
  fs.renameSync(join(root, 'a.txt'), join(root, 'b.txt'));
  check('', 'untracked_file');
  assert.equal(opened.mock.callCount(), 0);
});

test('a same-length replacement during open is rejected before reading the replacement', context => {
  const root = scratch(context);
  const replacement = join(scratch(context), 'other');
  const file = join(root, 'README');
  fs.writeFileSync(file, 'ok');
  fs.writeFileSync(replacement, 'ok');
  const open = fs.openSync;
  context.mock.method(fs, 'openSync', (name, flags) => {
    fs.renameSync(replacement, file);
    return open(name, flags);
  });
  context.mock.method(fs, 'readSync', () => assert.fail('read replacement'));
  assert.throws(() => checkTree(root, entry('README', 'ok'), ['README']), { message: 'file_changed' });
});

test('a file growing during a bounded read fails even if the original bytes still match', context => {
  const root = scratch(context);
  const file = join(root, 'README');
  fs.writeFileSync(file, 'ok');
  const read = fs.readSync;
  context.mock.method(fs, 'readSync', (descriptor, buffer) => {
    assert.equal(buffer.length, 2);
    const count = read(descriptor, buffer);
    fs.appendFileSync(file, 'extra');
    return count;
  });
  assert.throws(() => checkTree(root, entry('README', 'ok'), ['README']), /file_changed/);
});

test('the 128 KiB boundary works in subdirectories and only a real Git directory is exempt', context => {
  const root = scratch(context);
  const bytes = Buffer.alloc(128 * 1024, 'a');
  const tree = entry('sub/a', bytes, '100755');
  fs.mkdirSync(join(root, 'sub'));
  fs.writeFileSync(join(root, 'sub', 'a'), bytes);
  fs.mkdirSync(join(root, '.git'));
  checkTree(root, tree, ['sub/a']);
  fs.rmdirSync(join(root, '.git'));
  fs.symlinkSync(scratch(context), join(root, '.git'), 'junction');
  assert.throws(() => checkTree(root, tree, ['sub/a']), { message: 'unsafe_tree' });
});

function repository(context, readme = Buffer.from('说明\n'), license = Buffer.from('Terms\r\n')) {
  const root = scratch(context);
  const destination = scratch(context);
  fs.mkdirSync(join(root, '.git'));
  const env = { ProgramFiles: root };
  const txt = Buffer.from('Nested notes\n');
  const approved = new Map([['README.md', readme], ['LICENSE', license], [nested, txt]]);
  const git = {
    root, destination, env, readme, license, txt, head: profile.commit, origin: 'https://github.com/' + profile.repo + '.git',
    tree: profile.files.map(name => approved.has(name) ? entry(name, approved.get(name)) : entry(name, 'unselected', '100755')).join(''),
    blobs: new Map([...approved.values()].map(bytes => [oid(bytes), bytes])), requests: [],
    verify: create => verifyDocuments(profile, root, env, destination, create),
  };
  context.mock.method(child, 'execFileSync', (binary, args, options) => {
    assert.equal(binary, join(root, 'Git', 'bin', 'git.exe'));
    assert.equal(args[args.indexOf('-C') + 1], root);
    assert.ok(['--no-optional-locks', '--no-replace-objects', 'core.hooksPath=NUL', 'core.fsmonitor=false']
      .every(arg => args.includes(arg)));
    assert.equal(options.env.GIT_NO_LAZY_FETCH, '1');
    assert.equal(options.env.GIT_ALLOW_PROTOCOL, '');
    if (args.includes('config')) {
      assert.deepEqual(args.slice(-4), ['config', '--local', '--get', 'remote.origin.url']);
      return git.origin + '\n';
    }
    if (args.includes('rev-parse')) {
      assert.deepEqual(args.slice(-3), ['rev-parse', '--verify', 'HEAD']);
      return git.head + '\n';
    }
    if (args.includes('ls-tree')) {
      assert.deepEqual(args.slice(-3), ['ls-tree', '-rz', profile.commit]);
      return git.tree;
    }
    const [command, operation, hash] = args.slice(-3);
    assert.equal(command, 'cat-file');
    git.requests.push([operation, hash]);
    assert.ok(git.blobs.has(hash), 'unapproved Git object');
    if (operation === '-s') return git.blobs.get(hash).length + '\n';
    assert.equal(operation, 'blob');
    assert.equal(options.maxBuffer, 128 * 1024);
    return git.blobs.get(hash);
  });
  return git;
}

test('materializes only approved raw blobs and rechecks the exact copy without Git body reads or repairs', context => {
  const git = repository(context);
  assert.deepEqual(profile.documents, ['README.md', 'LICENSE', nested]);
  const copy = join(git.destination, 'README.md');
  fs.writeFileSync(join(git.root, 'README.md'), 'uncommitted');
  fs.writeFileSync(join(git.root, 'run.cmd'), 'unapproved');
  for (const operation of ['openSync', 'readFileSync', 'readdirSync']) {
    const original = fs[operation];
    context.mock.method(fs, operation, (file, ...args) => {
      assert.ok(file !== git.root && !String(file).startsWith(git.root + sep), 'accessed original working tree');
      return original(file, ...args);
    });
  }
  git.verify(true);
  const approved = [oid(git.readme), oid(git.license), oid(git.txt)];
  assert.deepEqual(git.requests, [...approved.map(hash => ['-s', hash]), ...approved.map(hash => ['blob', hash])]);
  assert.deepEqual(fs.readdirSync(git.destination).sort(), ['LICENSE', 'MAS', 'README.md']);
  assert.deepEqual(fs.readFileSync(copy), git.readme);
  assert.deepEqual(fs.readFileSync(join(git.destination, 'LICENSE')), git.license);
  assert.deepEqual(fs.readFileSync(join(git.destination, nested)), git.txt);
  git.requests.length = 0;
  git.verify();
  fs.mkdirSync(join(git.destination, '.git'));
  assert.throws(() => git.verify(), /untracked_directory/);
  fs.rmdirSync(join(git.destination, '.git'));
  fs.writeFileSync(copy, '说明\r\n');
  assert.throws(() => git.verify(), { message: 'project_drift' });
  assert.equal(fs.readFileSync(copy, 'utf8'), '说明\r\n');
  fs.unlinkSync(join(git.destination, nested));
  assert.throws(() => git.verify(), { message: 'missing_files' });
  assert.deepEqual(git.requests, []);
});

test('creation requires a separate, existing, empty real directory and never overwrites a late arrival', context => {
  const { root, destination, env, verify, requests } = repository(context);
  const linked = join(scratch(context), 'linked');
  fs.symlinkSync(destination, linked, 'junction');
  for (const target of [root, join(root, '.git'), linked, join(destination, 'missing')]) {
    assert.throws(() => verifyDocuments(profile, root, env, target, true), /unsafe_destination/);
  }
  const copy = join(destination, 'README.md');
  fs.writeFileSync(copy, 'existing');
  assert.throws(() => verify(true), /destination_not_empty/);
  assert.deepEqual(requests, []);
  fs.unlinkSync(copy);
  const write = fs.writeFileSync;
  context.mock.method(fs, 'writeFileSync', (file, ...args) => {
    write(copy, 'late');
    return write(file, ...args);
  });
  assert.throws(() => verify(true), /document_write_failed/);
  assert.equal(fs.readFileSync(copy, 'utf8'), 'late');
});

test('does not populate a different directory substituted while reading Git objects', context => {
  const { blobs, destination, verify } = repository(context);
  const original = join(scratch(context), 'original');
  const lookup = blobs.get.bind(blobs);
  context.mock.method(blobs, 'get', hash => {
    fs.renameSync(destination, original);
    fs.mkdirSync(destination);
    return lookup(hash);
  }, { times: 1 });
  assert.throws(() => verify(true), /unsafe_destination/);
  assert.deepEqual(fs.readdirSync(destination), []);
});

test('origin, HEAD, tracked paths and non-executable blob modes are required before any blob requests', context => {
  const git = repository(context);
  const { root, env, tree, origin, head, destination } = git;
  assert.throws(() => verifyDocuments({ ...profile, documents: undefined }, root, env, destination, true), /bad_documents/);
  git.origin = 'https://github.com/other/project';
  assert.throws(() => git.verify(true), /wrong_project/);
  git.origin = origin;
  git.head = '0'.repeat(40);
  assert.throws(() => verifyRepo(profile, root, env), /wrong_project/);
  assert.throws(() => git.verify(true), /wrong_project/);
  git.head = head;
  git.tree = tree.replace(nested, 'different.txt');
  assert.throws(() => git.verify(true), /facts_not_in_commit/);
  git.tree = tree.replace('100644', '120000');
  assert.throws(() => git.verify(true), /unsupported_tree/);
  git.tree = tree.replace('100644', '100755');
  assert.throws(() => git.verify(true), /unsafe_document/);
  assert.deepEqual(git.requests, []);
});

test('all selected blob sizes pass before any body request and all hashes pass before any writes', context => {
  const git = repository(context);
  const last = oid(git.txt);
  git.blobs.set(last, Buffer.alloc(128 * 1024 + 1));
  assert.throws(() => git.verify(true), /file_too_large/);
  assert.deepEqual(git.requests, [...git.blobs.keys()].map(hash => ['-s', hash]));
  git.blobs.set(last, Buffer.alloc(git.txt.length, 'x'));
  assert.throws(() => git.verify(true), /document_mismatch/);
  assert.deepEqual(fs.readdirSync(git.destination), []);
});

for (const [kind, body] of Object.entries({
  invalid_utf8: Buffer.of(255), binary: 'text\0binary', shell: '#!/bin/sh\nexit', batch: '@echo off\r\n', credential: 'OPENAI_API_KEY=example',
})) {
  test('rejects disguised ' + kind + ' content before writing a document', context => {
    const git = repository(context, undefined, Buffer.from(body));
    assert.throws(() => git.verify(true), { message: 'unsafe_document' });
    assert.deepEqual(fs.readdirSync(git.destination), []);
  });
}

test('a started run cannot be replayed and a second process cannot occupy this device', context => {
  const dir = fs.mkdtempSync(join(tmpdir(), 'ledger-check-'));
  context.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const first = ledger(dir, 'run-one');
  first.record({ step: 'send_started' });
  assert.throws(() => ledger(dir, 'run-two'));
  first.close();
  assert.throws(() => ledger(dir, 'run-one'));
  const next = ledger(dir, 'run-two');
  next.close();
  assert.throws(() => ledger(dir, '../bad'));
});
