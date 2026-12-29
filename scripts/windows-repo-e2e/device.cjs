'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { createHash } = require('node:crypto');
const child = require('node:child_process');
const { ensure } = require('./checks.cjs');

const fileLimit = 128 * 1024;

function safeCode(error) {
  return /^[a-z][a-z0-9_]{1,60}$/.test(error?.message) ? error.message : 'unexpected_error';
}

function normalProvider(raw) {
  const fields = new Map();
  for (const line of raw.replace(/^\uFEFF/, '').split(/\r?\n/)) {
    if (!line.trim()) continue;
    const match = line.match(/^(OPENAI_BASE_URL|OPENAI_TOKEN|OPENAI_API_KEY|OPENAI_MODEL_NAME|OPENAI_MODEL|JCODE_MODEL)=(\S+)$/);
    ensure(match, 'provider_invalid');
    const name = match[1].includes('MODEL') ? 'JCODE_MODEL' : match[1].replace('API_KEY', 'TOKEN');
    const value = match[2].replace(/^(['"])(.+)\1$/, '$2');
    ensure(!fields.has(name) && /^[\x21-\x7e]+$/.test(value) && !/['"\\]/.test(value), 'provider_invalid');
    fields.set(name, value);
  }
  let url;
  try { url = new URL(fields.get('OPENAI_BASE_URL')); } catch { throw new Error('provider_invalid'); }
  ensure(fields.size === 3 && url.protocol === 'https:' && !url.username && !url.password
    && !url.search && !url.hash && /^[a-zA-Z0-9_.:/-]{1,128}$/.test(fields.get('JCODE_MODEL')), 'provider_invalid');
  return Array.from(fields, ([name, value]) => name + '=' + value + '\n').join('');
}

function restrictEnvironment(source) {
  const result = {};
  for (const [key, value] of Object.entries(source)) {
    ensure(!value || !/^(AGENT_SOCIAL_|SAIRN_(?:CLI_|SKILL_|API_|CONFIG_|DAEMON_)|WSL_DISTRO_NAME)/i.test(key), 'unexpected_environment');
    if (/^(path|pathext|systemroot|windir|programfiles|programw6432|programfiles\(x86\)|localappdata|appdata|userprofile|username|userdomain|temp|tmp|comspec|homedrive|homepath|processor_architecture|os|programdata)$/i.test(key)) {
      result[key] = value;
    }
  }
  return result;
}

function checkProfile(profile) {
  ensure(typeof profile.repo === 'string' && /^[\w.-]+\/[\w.-]+$/.test(profile.repo)
    && !profile.repo.split('/').some(part => part.startsWith('.'))
    && Number.isSafeInteger(profile.repoId) && profile.repoId > 0 && /^[a-f0-9]{40}$/.test(profile.commit)
    && Array.isArray(profile.files) && profile.files.length >= 2 && profile.files.length <= 128
    && new Set(profile.files).size === profile.files.length && profile.files.every(file =>
      typeof file === 'string' && file.split('/').every(part => /^[\w-][\w. -]*$/.test(part)))
    && Array.isArray(profile.purpose) && profile.purpose.length > 0
    && profile.purpose.every(term => typeof term === 'string' && term.trim().length >= 2), 'bad_profile');
  const { documents, files } = profile;
  if (documents !== undefined) {
    ensure(Array.isArray(documents) && documents.length > 0 && documents.length <= files.length
      && documents.every(name => files.includes(name) && name.split('/').every(safePart)
        && /^(?:README|LICENSE|COPYING|[\w-][\w -]*\.(?:md|txt))$/i.test(path.posix.basename(name))), 'bad_documents');
    const paths = [...documents, ...directories(documents)];
    ensure(new Set(paths.map(name => name.toLowerCase())).size === paths.length, 'bad_documents');
  }
}

function safePart(name) {
  return !/[ .]$|^(?:con|prn|aux|nul|com\d|lpt\d) *(?:\.|$)/i.test(name)
    && !/(?:credential|secret|token|password|passwd|id_(?:rsa|dsa|ecdsa|ed25519)|(?:api|private|access)[ _-]?key)/i.test(name)
    && !/(?:^|[ _-])(?:env|netrc|auth|key|pem)(?:[ ._-]|$)/i.test(name);
}

function directories(names) {
  const dirs = new Set();
  for (const name of names) {
    for (let slash = name.indexOf('/'); slash >= 0; slash = name.indexOf('/', slash + 1)) {
      dirs.add(name.slice(0, slash));
    }
  }
  return dirs;
}

function regular(file, options) {
  const stat = fs.lstatSync(file, options);
  ensure(stat.isFile() && Number(stat.nlink) === 1 && !stat.isSymbolicLink()
    && fs.realpathSync.native(file) === file, 'unsafe_file');
  return stat;
}

function directoryAt(dir) {
  if (typeof dir !== 'string' || !path.isAbsolute(dir)) return;
  const stat = fs.lstatSync(dir, { bigint: true, throwIfNoEntry: false });
  if (stat?.isDirectory() && fs.realpathSync.native(dir) === dir) return stat;
}

function rejectReparse(paths) {
  if (process.platform !== 'win32') return;
  const system = path.dirname(process.report.getReport().sharedObjects.find(name => /\\System32\\ntdll\.dll$/i.test(name)));
  const shell = path.join(system, 'WindowsPowerShell', 'v1.0', 'powershell.exe');
  const script = [
    "$ErrorActionPreference = 'Stop'",
    '$reader = [IO.StreamReader]::new([Console]::OpenStandardInput(), [Text.UTF8Encoding]::new($false, $true))',
    'while ($null -ne ($file = $reader.ReadLine())) {',
    '  if ([IO.File]::GetAttributes($file) -band [IO.FileAttributes]::ReparsePoint) { exit 1 }',
    '}',
  ].join('\n');
  const result = child.spawnSync(shell, ['-NoLogo', '-NoProfile', '-NonInteractive', '-Command', script], {
    env: { ...restrictEnvironment(process.env), PSModulePath: path.join(path.dirname(shell), 'Modules') },
    cwd: system, input: paths.join('\n'), stdio: ['pipe', 'ignore', 'ignore'], timeout: 15000, windowsHide: true,
  });
  ensure(!result.error && result.status === 0, 'unsafe_tree');
}

function readChecked(file, stat) {
  const same = current => ensure(current.isFile() && current.nlink === 1n && current.size === stat.size
    && current.dev === stat.dev && current.ino === stat.ino, 'file_changed');
  same(regular(file, { bigint: true }));
  const flags = fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0) | (fs.constants.O_NONBLOCK ?? 0);
  const descriptor = fs.openSync(file, flags);
  try {
    same(fs.fstatSync(descriptor, { bigint: true }));
    const bytes = Buffer.alloc(Number(stat.size));
    ensure(fs.readSync(descriptor, bytes) === bytes.length, 'file_changed');
    same(fs.fstatSync(descriptor, { bigint: true }));
    same(regular(file, { bigint: true }));
    return bytes;
  } finally {
    fs.closeSync(descriptor);
  }
}

function blobHash(bytes) {
  return createHash('sha1').update('blob ' + bytes.length + '\0').update(bytes).digest('hex');
}

function decode(bytes, code) {
  try { return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes); }
  catch { throw new Error(code); }
}

function checkDocument(bytes) {
  const text = decode(bytes, 'unsafe_document');
  const credential = /-----BEGIN [A-Z ]*PRIVATE KEY-----|as_[a-z]_[\w-]{43}|(?:password|api[_-]?key|token|secret)["']?\s*[:=]\s*\S/i;
  ensure(!/[\x00-\x08\x0b\x0e-\x1f]/.test(text)
    && !/^(?:#!|@?echo\s+off\b|<script\b|\[InternetShortcut\])/i.test(text.trimStart())
    && !credential.test(text), 'unsafe_document');
}

function committed(tree, files) {
  const expected = new Map();
  for (const line of tree.split('\0').filter(Boolean)) {
    const match = /^(100644|100755) blob ([a-f0-9]{40})\t([^\r\n]+)$/.exec(line);
    ensure(match && !expected.has(match[3]) && expected.size < 4096, 'unsupported_tree');
    expected.set(match[3], { mode: match[1], hash: match[2] });
  }
  ensure(files.every(file => expected.has(file)), 'facts_not_in_commit');
  return expected;
}

function checkTree(root, tree, files) {
  checkCopy(root, committed(tree, files), true);
}

function checkCopy(root, expected, checkout) {
  ensure(directoryAt(root), 'unsafe_tree');
  const dirs = directories(expected.keys());
  const paths = [root];
  const pending = [];
  let total = 0;
  const visit = directory => {
    for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
      const file = path.join(directory, entry.name);
      const name = path.relative(root, file).split(path.sep).join('/');
      ensure(!entry.isSymbolicLink() && fs.realpathSync.native(file) === file, 'unsafe_tree');
      paths.push(file);
      if (checkout && directory === root && entry.name === '.git') {
        ensure(entry.isDirectory(), 'unsafe_tree');
        continue;
      }
      if (entry.isDirectory()) {
        ensure(dirs.has(name), 'untracked_directory');
        visit(file);
        continue;
      }
      ensure(expected.has(name) && entry.isFile(), 'untracked_file');
      const stat = regular(file, { bigint: true });
      ensure(stat.size <= fileLimit, 'file_too_large');
      total += Number(stat.size);
      ensure(total <= 32 * 1024 * 1024, 'tree_too_large');
      pending.push({ file, stat, hash: expected.get(name).hash });
      expected.delete(name);
    }
  };
  visit(root);
  ensure(expected.size === 0, 'missing_files');
  rejectReparse(paths);

  for (const { file, stat, hash } of pending) {
    const bytes = readChecked(file, stat);
    if (blobHash(bytes) !== hash) {
      ensure(checkout, 'project_drift');
      const text = decode(bytes, 'project_drift');
      ensure(blobHash(Buffer.from(text.replaceAll('\r\n', '\n'))) === hash, 'project_drift');
    }
    if (!checkout) checkDocument(bytes);
  }
}

function checkIsolation(status, root) {
  const canonical = directory => path.win32.normalize(directory.replace(/^\\\\\?\\/, '')).toLowerCase().replace(/\\$/, '') + '\\';
  const candidate = canonical(root);
  ensure(status?.serving === true && Array.isArray(status.agents ?? []), 'unknown_roster');
  for (const agent of status.agents ?? []) {
    ensure(agent.repo && agent.workspace, 'shared_checkout');
    for (const current of [agent.repo, agent.workspace]) {
      const protectedPath = canonical(current);
      ensure(!candidate.startsWith(protectedPath) && !protectedPath.startsWith(candidate), 'shared_checkout');
    }
  }
}

function baseline(profile, root, env) {
  checkProfile(profile);
  ensure(directoryAt(root) && directoryAt(path.join(root, '.git')), 'unsafe_project_root');
  rejectReparse([root, path.join(root, '.git')]);
  const git = path.join(env.ProgramFiles || env.PROGRAMFILES, 'Git', 'bin', 'git.exe');
  const gitEnv = { ...restrictEnvironment(env), GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: 'NUL',
    GIT_ALLOW_PROTOCOL: '', GIT_NO_LAZY_FETCH: '1', GIT_TERMINAL_PROMPT: '0' };
  const read = (...args) => {
    const blob = args[1] === 'blob';
    try {
      return child.execFileSync(git, ['--no-optional-locks', '--no-replace-objects', '-C', root,
        '-c', 'core.hooksPath=NUL', '-c', 'core.fsmonitor=false', ...args], {
        env: gitEnv, encoding: blob ? null : 'utf8', maxBuffer: blob ? fileLimit : 1024 * 1024,
        timeout: 15000, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true,
      });
    } catch { throw new Error('git_read_failed'); }
  };
  const remote = read('config', '--local', '--get', 'remote.origin.url').trim().replace(/\.git$/i, '').toLowerCase();
  ensure(['https://github.com/', 'git@github.com:'].some(prefix => remote === prefix + profile.repo.toLowerCase())
    && read('rev-parse', '--verify', 'HEAD').trim() === profile.commit, 'wrong_project');
  return { read, tree: read('ls-tree', '-rz', profile.commit) };
}

function verifyRepo(profile, root, env) {
  checkTree(root, baseline(profile, root, env).tree, profile.files);
}

function readDocuments(selected, read) {
  for (const item of selected.values()) {
    const size = read('cat-file', '-s', item.hash).trim();
    ensure(/^\d+$/.test(size), 'invalid_blob_size');
    item.size = Number(size);
    ensure(item.size <= fileLimit, 'file_too_large');
  }
  for (const item of selected.values()) {
    item.bytes = read('cat-file', 'blob', item.hash);
    ensure(item.bytes.length === item.size && blobHash(item.bytes) === item.hash, 'document_mismatch');
    checkDocument(item.bytes);
  }
}

function verifyDocuments(profile, root, env, destination, create = false) {
  ensure(profile.documents !== undefined, 'bad_documents');
  const { read, tree } = baseline(profile, root, env);
  const expected = committed(tree, profile.files);
  const selected = new Map();
  for (const name of profile.documents) {
    const item = expected.get(name);
    ensure(item.mode === '100644', 'unsafe_document');
    selected.set(name, item);
  }
  const original = directoryAt(destination);
  ensure(original, 'unsafe_destination');
  const source = root.toLowerCase() + path.sep;
  const target = destination.toLowerCase() + path.sep;
  ensure(!target.startsWith(source) && !source.startsWith(target), 'unsafe_destination');
  if (create === true) {
    rejectReparse([destination]);
    ensure(fs.readdirSync(destination).length === 0, 'destination_not_empty');
    readDocuments(selected, read);
    const current = directoryAt(destination);
    ensure(current && current.dev === original.dev && current.ino === original.ino, 'unsafe_destination');
    ensure(fs.readdirSync(destination).length === 0, 'destination_not_empty');
    for (const name of directories(selected.keys())) {
      const dir = path.join(destination, name);
      try { fs.mkdirSync(dir, { mode: 0o700 }); } catch { throw new Error('document_write_failed'); }
      ensure(directoryAt(dir), 'unsafe_destination');
    }
    for (const [name, item] of selected) {
      try { fs.writeFileSync(path.join(destination, name), item.bytes, { flag: 'wx', mode: 0o600 }); }
      catch { throw new Error('document_write_failed'); }
    }
  }
  checkCopy(destination, selected, false);
}

function ledger(directory, name) {
  ensure(/^[a-z0-9][a-z0-9-]{1,60}$/.test(name), 'invalid_run_name');
  const lock = path.join(directory, 'running.lock');
  try { fs.writeFileSync(lock, name, { flag: 'wx', mode: 0o600 }); } catch { throw new Error('device_busy'); }
  let file;
  try { file = fs.openSync(path.join(directory, name + '.jsonl'), 'wx', 0o600); } catch {
    fs.unlinkSync(lock);
    throw new Error('previous_attempt');
  }
  return {
    record(event) {
      fs.writeFileSync(file, JSON.stringify({ at: new Date().toISOString(), ...event }) + '\n');
      fs.fsyncSync(file);
    },
    close() { fs.closeSync(file); fs.unlinkSync(lock); },
  };
}

module.exports = { safeCode, normalProvider, restrictEnvironment, checkProfile, regular, readChecked, checkTree, checkIsolation,
  verifyRepo, verifyDocuments, ledger };
