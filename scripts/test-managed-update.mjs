import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { applyManagedUpdate, availability, checkManagedUpdate, extractBinary, hasManagedProvenance, installManagedFiles,
  recordManagedProvenance, selectAsset, writeVerifiedArchive } from '../bin/managed-update.js';

const platform = 'arm64';
const current = '10.4.0';
const target = '10.4.1';
const assetName = 'figma-rust-mcp-macos-arm64.tar.gz';
const archiveData = 'verified-archive';
const githubDigest = data => 'sha256:' + createHash('sha256').update(data).digest('hex');
const asset = (version, overrides = {}) => ({
  name: assetName, size: Buffer.byteLength(archiveData), digest: githubDigest(archiveData),
  browser_download_url: `https://github.com/BuiHung1612/figma-mcp/releases/download/v${version}/${assetName}`,
  ...overrides,
});
const release = (version = target, overrides = {}) => ({ version, assets: [asset(version, overrides)] });
const readState = dirs => JSON.parse(fs.readFileSync(dirs.state, 'utf8'));

function testService(t) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'figma-rust-mcp-update-test-'));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const original = path.join(home, 'npm-cache');
  const helper = path.join(home, 'helper');
  fs.writeFileSync(original, current);
  fs.writeFileSync(helper, 'helper contents');
  const dirs = installManagedFiles(home, original, helper);
  assert.equal(fs.readFileSync(dirs.helper, 'utf8'), 'helper contents');
  const seen = [];
  let activeVersion = current;
  const deps = {
    verifyService(d) { assert.equal(d.binary, dirs.binary); seen.push('verify'); },
    localVersion(file, expected) { assert.equal(fs.readFileSync(file, 'utf8'), expected); seen.push('version:' + expected); },
    async liveVersion(port) { assert.equal(port, 41730); return activeVersion; },
    async latestRelease() { return release(); },
    async downloadAsset(a, dest) {
      seen.push('download');
      await writeVerifiedArchive(new Response(archiveData), a, dest);
    },
    extractBinary(archive, dest) {
      assert.equal(fs.readFileSync(archive, 'utf8'), archiveData);
      fs.writeFileSync(dest, target, { mode: 0o700 });
    },
    restartService() { seen.push('restart'); activeVersion = fs.readFileSync(dirs.binary, 'utf8'); },
    async waitForVersion(port, expected) {
      assert.equal(port, 41730);
      seen.push('wait:' + expected);
      return expected === activeVersion;
    },
  };
  return { dirs, seen, deps, options: { home, current, target, port: '41730', architecture: platform } };
}

test('accepts only an exact newer same-major version and identifies new majors', () => {
  assert.equal(availability('10.9.5', '10.10.0').available, true);
  assert.equal(availability('10.10.0', '10.9.9').available, false);
  assert.equal(availability(current, current).available, false);
  assert.equal(availability(current, '11.0.0').requiresManual, true);
  assert.throws(() => availability(current, '10.4.1-rc.0'), /exact stable version/);
  assert.throws(() => availability(current, '10.04.1'), /exact stable version/);
});

test('requires the exact official asset URL, trusted digest and unambiguous platform', () => {
  assert.equal(selectAsset(release(), target, platform).digest, githubDigest(archiveData));
  assert.throws(() => selectAsset(release(), '10.4.2', platform), /release changed/);
  assert.throws(() => selectAsset(release(target, { digest: null }), target, platform), /metadata/);
  assert.throws(() => selectAsset(release(target, { browser_download_url: 'https://example.test/asset' }), target, platform), /metadata/);
  assert.throws(() => selectAsset(release(), target, 'x64'), /missing or ambiguous/);
});

test('extracts the fixed inert member using the platform tar without creating any archive path', {
  skip: !fs.existsSync('/usr/bin/tar'),
}, t => {
  const { options } = testService(t);
  const root = options.home;
  const bin = path.join(root, 'figma-rust-mcp');
  const archive = path.join(root, 'archive.tar.gz');
  const stage = path.join(root, 'stage');
  fs.writeFileSync(bin, 'inert fixture');
  fs.writeFileSync(path.join(root, 'extra'), 'inert extra member');
  execFileSync('/usr/bin/tar', ['-czf', archive, '-C', root, 'figma-rust-mcp']);
  extractBinary(archive, stage);
  assert.equal(fs.readFileSync(stage, 'utf8'), 'inert fixture');
  execFileSync('/usr/bin/tar', ['-czf', archive, '-C', root, 'figma-rust-mcp', 'extra']);
  assert.throws(() => extractBinary(archive, stage + '2'), /only the expected regular executable/);
  assert.equal(fs.existsSync(stage + '2'), false);
});

test('managed check caches one release lookup and advertises manual-only major upgrades', async t => {
  const { options } = testService(t);
  let calls = 0;
  const deps = { async latestRelease() { calls++; return release('11.0.0'); } };
  assert.equal((await checkManagedUpdate(options, deps)).requiresManual, true);
  assert.equal((await checkManagedUpdate(options, deps)).available, false);
  assert.equal(calls, 1);
});

test('only the exact verified cache executable may become a managed service', t => {
  const { options } = testService(t);
  const cached = path.join(options.home, 'npm-cache');
  const source = asset(current).browser_download_url;
  assert.equal(hasManagedProvenance(cached, cached, current, source), false);
  recordManagedProvenance(cached, current, source);
  assert.equal(hasManagedProvenance(cached, cached, current, source), true);
  assert.equal(hasManagedProvenance(cached, path.join(options.home, 'some-build'), current, source), false);
  fs.appendFileSync(cached, 'modified');
  assert.equal(hasManagedProvenance(cached, cached, current, source), false);
});

test('the managed executable is swapped only after verification and matching health', async t => {
  const { dirs, seen, deps, options } = testService(t);
  assert.equal(await applyManagedUpdate(options, deps), true);
  assert.equal(readState(dirs).phase, 'applied');
  assert.equal(fs.readFileSync(dirs.binary, 'utf8'), target);
  assert.equal(seen.filter(v => v === 'restart').length, 1);
  assert.ok(seen.indexOf('version:' + target) < seen.indexOf('restart'));
  assert.equal(fs.existsSync(dirs.lock), false);
  assert.ok(fs.readdirSync(dirs.serviceDir).every(f => !f.startsWith('.update-')));
});

test('a major jump, or an archive checksum failure, leaves the installed service untouched', async t => {
  const { dirs, seen, deps, options } = testService(t);
  assert.equal(await applyManagedUpdate({ ...options, target: '11.0.0' }, deps), false);
  assert.match(readState(dirs).reason, /same major/);
  assert.equal(seen.includes('download'), false);
  deps.downloadAsset = (a, dest) => writeVerifiedArchive(new Response('X'.repeat(a.size)), a, dest);
  assert.equal(await applyManagedUpdate(options, deps), false);
  assert.match(readState(dirs).reason, /checksum/);
  assert.equal(fs.readFileSync(dirs.binary, 'utf8'), current);
  assert.equal(seen.includes('restart'), false);
});

test('failure of the newly activated bridge rolls back the old executable and verifies health', async t => {
  const { dirs, seen, deps, options } = testService(t);
  const success = deps.waitForVersion;
  deps.waitForVersion = (port, expected) => expected === target ? false : success(port, expected);
  assert.equal(await applyManagedUpdate(options, deps), false);
  assert.equal(readState(dirs).phase, 'failed');
  assert.match(readState(dirs).reason, /previous version was restored and verified/);
  assert.equal(fs.readFileSync(dirs.binary, 'utf8'), current);
  assert.equal(seen.filter(v => v === 'restart').length, 2);
  assert.equal(fs.existsSync(dirs.lock), false);
});

test('rejects a second update without deleting the first worker’s lock or status', async t => {
  const { dirs, seen, deps, options } = testService(t);
  fs.writeFileSync(dirs.lock, 'locked');
  fs.writeFileSync(dirs.state, '{"phase":"downloading"}');
  await assert.rejects(() => applyManagedUpdate(options, deps), /EEXIST/);
  assert.equal(fs.readFileSync(dirs.lock, 'utf8'), 'locked');
  assert.equal(readState(dirs).phase, 'downloading');
  assert.deepEqual(seen, []);
});
