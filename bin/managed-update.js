// Copied verbatim as ~/.figma-rust-mcp/managed-update.mjs by the macOS service installer.
// No dependencies or externally configurable download hosts, service name or archive member.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const SERVICE_LABEL = 'io.github.figma-rust-mcp.server';
const EXECUTABLE = 'figma-rust-mcp';
const REPOSITORY = 'BuiHung1612/figma-mcp';
const RELEASES = `https://api.github.com/repos/${REPOSITORY}/releases/latest`;
const DOWNLOAD = `https://github.com/${REPOSITORY}/releases/download`;
const MAX_ARCHIVE = 64 << 20;
const MAX_BINARY = 96 << 20;
const MAX_RELEASE = 512 << 10;
const TTL_MS = 10 * 60_000;
const VERSION = /^(0|[1-9][0-9]{0,6})\.(0|[1-9][0-9]{0,6})\.(0|[1-9][0-9]{0,6})$/;
const DIGEST = /^sha256:([0-9a-f]{64})$/;
const DOWNLOAD_HOSTS = new Set(['github.com', 'release-assets.githubusercontent.com', 'objects.githubusercontent.com']);

export function managedPaths(home) {
  const appDir = path.join(home, '.figma-rust-mcp');
  const serviceDir = path.join(appDir, 'service');
  return {
    appDir, serviceDir, binary: path.join(serviceDir, EXECUTABLE),
    helper: path.join(appDir, 'managed-update.mjs'),
    state: path.join(appDir, 'update-status.json'),
    cache: path.join(appDir, 'managed-update-check.json'),
    lock: path.join(serviceDir, 'update.lock'),
    plist: path.join(home, 'Library', 'LaunchAgents', SERVICE_LABEL + '.plist'),
  };
}

function checkedVersion(version) {
  if (typeof version !== 'string' || !VERSION.test(version)) throw new Error('Expected an exact stable version.');
  return version.split('.').map(Number);
}

export function availability(current, latest) {
  const a = checkedVersion(current);
  const b = checkedVersion(latest);
  const first = b.findIndex((n, i) => n !== a[i]);
  const newer = first >= 0 && b[first] > a[first];
  return {
    current, latest, available: newer && a[0] === b[0], requiresManual: newer && a[0] !== b[0],
    ...(newer && a[0] !== b[0] ? { reason: 'New major versions require a manual upgrade.' } : {}),
  };
}

function exactPort(port) {
  if (!/^[1-9]\d{3,4}$/.test(String(port)) || Number(port) < 1024 || Number(port) > 65535) {
    throw new Error('Invalid active bridge port.');
  }
  return Number(port);
}

function requirePrivateDirectory(dir) {
  const st = fs.lstatSync(dir);
  if (!st.isDirectory() || (process.platform !== 'win32' &&
      (st.uid !== process.getuid() || (st.mode & 0o022) !== 0))) {
    throw new Error('Managed updater directory is not private to this user.');
  }
}

function requireOwnedFile(file) {
  const st = fs.lstatSync(file);
  if (!st.isFile() || (process.platform !== 'win32' &&
      (st.uid !== process.getuid() || (st.mode & 0o022) !== 0))) {
    throw new Error('Managed service binary is not an owned regular file.');
  }
}

export function installManagedFiles(home, sourceBinary, sourceHelper) {
  const dirs = managedPaths(home);
  for (const dir of [dirs.appDir, dirs.serviceDir]) {
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
    requirePrivateDirectory(dir);
  }
  const temp = fs.mkdtempSync(path.join(dirs.serviceDir, '.setup-'));
  try {
    fs.copyFileSync(sourceBinary, path.join(temp, 'binary'), fs.constants.COPYFILE_EXCL);
    fs.chmodSync(path.join(temp, 'binary'), 0o700);
    fs.copyFileSync(sourceHelper, path.join(temp, 'helper'), fs.constants.COPYFILE_EXCL);
    fs.chmodSync(path.join(temp, 'helper'), 0o600);
    fs.renameSync(path.join(temp, 'helper'), dirs.helper);
    fs.renameSync(path.join(temp, 'binary'), dirs.binary);
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
  return dirs;
}

function writeJson(file, value) {
  const temp = fs.mkdtempSync(path.join(path.dirname(file), '.json-'));
  try {
    const output = path.join(temp, 'value');
    fs.writeFileSync(output, JSON.stringify(value) + '\n', { flag: 'wx', mode: 0o600 });
    fs.renameSync(output, file);
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
}

// Record the exact cached executable that came from the checksummed package download.
export function recordManagedProvenance(binary, version, url) {
  requireOwnedFile(binary);
  const digest = createHash('sha256').update(fs.readFileSync(binary)).digest('hex');
  writeJson(binary + '.provenance.json', { version, url, digest });
}

export function hasManagedProvenance(binary, expectedCachePath, version, source) {
  if (path.resolve(binary) !== expectedCachePath) return false;
  try {
    requireOwnedFile(binary);
    requireOwnedFile(binary + '.provenance.json');
    if (fs.realpathSync(binary) !== path.join(fs.realpathSync(path.dirname(binary)), path.basename(binary))) return false;
    const metadata = JSON.parse(fs.readFileSync(binary + '.provenance.json', 'utf8'));
    return metadata.version === version && metadata.url === source &&
      metadata.digest === createHash('sha256').update(fs.readFileSync(binary)).digest('hex');
  } catch { return false; }
}

async function boundedResponse(url, hosts, signal, headers = {}) {
  let requested = new URL(url);
  for (let i = 0; i < 5; i++) {
    if (requested.protocol !== 'https:' || !hosts.has(requested.hostname) || requested.port ||
        requested.username || requested.password) throw new Error('Untrusted GitHub redirect.');
    const response = await fetch(requested, { redirect: 'manual', signal, headers });
    if (response.status >= 300 && response.status < 400) {
      await response.body?.cancel().catch(() => {});
      const redirected = response.headers.get('location');
      if (!redirected) throw new Error('Missing GitHub redirect target.');
      requested = new URL(redirected, requested);
      continue;
    }
    if (!response.ok || !response.body) {
      await response.body?.cancel().catch(() => {});
      throw new Error(`GitHub returned HTTP ${response.status}.`);
    }
    return response;
  }
  throw new Error('Too many GitHub redirects.');
}

async function eachChunk(response, maximum, useChunk) {
  const length = Number(response.headers.get('content-length'));
  if (Number.isFinite(length) && length > maximum) {
    await response.body.cancel().catch(() => {});
    throw new Error('Update response exceeds the size limit.');
  }
  let bytes = 0;
  const stream = response.body.getReader();
  try {
    while (true) {
      const { value, done } = await stream.read();
      if (done) return bytes;
      bytes += value.length;
      if (bytes > maximum) throw new Error('Update response exceeds the size limit.');
      useChunk(value);
    }
  } catch (error) {
    await stream.cancel().catch(() => {});
    throw error;
  } finally {
    stream.releaseLock();
  }
}

async function latestRelease() {
  const response = await boundedResponse(RELEASES, new Set(['api.github.com']), AbortSignal.timeout(6500),
    { Accept: 'application/vnd.github+json', 'User-Agent': EXECUTABLE });
  const chunks = [];
  await eachChunk(response, MAX_RELEASE, chunk => chunks.push(chunk));
  const release = JSON.parse(Buffer.concat(chunks).toString('utf8'));
  if (release.draft !== false || release.prerelease !== false || typeof release.tag_name !== 'string' ||
      !release.tag_name.startsWith('v')) throw new Error('GitHub did not return a stable release.');
  const version = release.tag_name.slice(1);
  checkedVersion(version);
  return { version, assets: Array.isArray(release.assets) ? release.assets : [] };
}

export function selectAsset(release, target, architecture) {
  checkedVersion(target);
  if (release.version !== target) throw new Error('The available release changed; check again.');
  if (!['arm64', 'x64'].includes(architecture)) throw new Error('Unsupported Mac architecture.');
  const name = `figma-rust-mcp-macos-${architecture === 'arm64' ? 'arm64' : 'x86_64'}.tar.gz`;
  const matches = release.assets.filter(a => a && a.name === name);
  if (matches.length !== 1) throw new Error('The Mac release asset is missing or ambiguous.');
  const [{ size, digest, browser_download_url: url }] = matches;
  if (url !== `${DOWNLOAD}/v${target}/${name}` || !Number.isInteger(size) || size < 1 ||
      size > MAX_ARCHIVE || typeof digest !== 'string' || !DIGEST.test(digest)) {
    throw new Error('The official Mac asset lacks usable size or SHA-256 metadata.');
  }
  return { size, digest, url };
}

async function downloadAsset(asset, archive) {
  const response = await boundedResponse(asset.url, DOWNLOAD_HOSTS, AbortSignal.timeout(25_000),
    { 'User-Agent': EXECUTABLE });
  return writeVerifiedArchive(response, asset, archive);
}

export async function writeVerifiedArchive(response, asset, archive) {
  if (!response.body || !Number.isInteger(asset.size) || asset.size < 1 ||
      asset.size > MAX_ARCHIVE || !DIGEST.test(asset.digest)) throw new Error('Unusable release archive metadata.');
  const sha = createHash('sha256');
  const file = fs.openSync(archive, 'wx', 0o600);
  try {
    const bytes = await eachChunk(response, asset.size, chunk => {
      sha.update(chunk);
      let offset = 0;
      while (offset < chunk.length) {
        const n = fs.writeSync(file, chunk, offset, chunk.length - offset);
        if (n <= 0) throw new Error('Could not write the update archive.');
        offset += n;
      }
    });
    if (bytes !== asset.size || `sha256:${sha.digest('hex')}` !== asset.digest) {
      throw new Error('Release archive size or checksum did not match.');
    }
  } finally {
    fs.closeSync(file);
  }
}

export function extractBinary(archive, staged) {
  const env = { ...process.env, LC_ALL: 'C' };
  const names = execFileSync('/usr/bin/tar', ['-tzf', archive], { encoding: 'utf8', env, timeout: 4000, maxBuffer: 4096 });
  const metadata = execFileSync('/usr/bin/tar', ['-tvzf', archive], { encoding: 'utf8', env, timeout: 4000, maxBuffer: 4096 });
  if (names !== EXECUTABLE + '\n' || !metadata.startsWith('-') || metadata.trimEnd().includes('\n')) {
    throw new Error('Release archive must contain only the expected regular executable.');
  }
  // Read exactly one member to stdout, never ask tar to create any filesystem path.
  const bin = execFileSync('/usr/bin/tar', ['-xOzf', archive, '--', EXECUTABLE], { env, timeout: 8000, maxBuffer: MAX_BINARY });
  if (!bin.length) throw new Error('Release executable is empty.');
  fs.writeFileSync(staged, bin, { flag: 'wx', mode: 0o700 });
}

function localVersion(bin, version) {
  if (execFileSync(bin, ['--version'], { encoding: 'utf8', timeout: 3500, maxBuffer: 4096 }).trim() !== `${EXECUTABLE} ${version}`) {
    throw new Error('Release executable version does not match its tag.');
  }
}

async function liveVersion(port) {
  try {
    const result = await fetch(`http://127.0.0.1:${port}/plugin/version`,
      { redirect: 'error', signal: AbortSignal.timeout(800) });
    if (!result.ok || !result.body) return null;
    const chunks = [];
    await eachChunk(result, 4096, chunk => chunks.push(chunk));
    const json = JSON.parse(Buffer.concat(chunks).toString('utf8'));
    return json.status === 'ready' && json.name === EXECUTABLE ? json.version : null;
  } catch { return null; }
}

function serviceTarget() { return `gui/${process.getuid()}/${SERVICE_LABEL}`; }
function verifyService(dirs) {
  const program = execFileSync('/usr/bin/plutil', ['-extract', 'ProgramArguments.0', 'raw', '-o', '-', dirs.plist],
    { encoding: 'utf8', timeout: 2500, maxBuffer: 4096 }).trimEnd();
  if (program !== dirs.binary) throw new Error('LaunchAgent does not point to the managed binary.');
  const loaded = execFileSync('/bin/launchctl', ['print', serviceTarget()],
    { encoding: 'utf8', timeout: 3000, maxBuffer: 256 << 10 });
  if (!loaded.split('\n').some(line => {
    const entry = line.trim();
    return entry === `program = ${dirs.binary}` || entry === `program = "${dirs.binary}"`;
  })) {
    throw new Error('The running LaunchAgent is not the managed service.');
  }
}

function restartService() {
  execFileSync('/bin/launchctl', ['kickstart', '-k', serviceTarget()], { timeout: 6500, maxBuffer: 16384 });
}
async function waitForVersion(port, expected) {
  const until = Date.now() + 13_000;
  while (Date.now() < until) {
    if (await liveVersion(port) === expected) return true;
    await new Promise(resolve => setTimeout(resolve, 300));
  }
  return false;
}

const production = { latestRelease, downloadAsset, extractBinary, localVersion, liveVersion,
  verifyService, restartService, waitForVersion };

export async function checkManagedUpdate({ home, current, architecture = process.arch }, deps = production) {
  checkedVersion(current);
  const dirs = managedPaths(home);
  requirePrivateDirectory(dirs.appDir);
  let checked;
  try {
    const saved = JSON.parse(fs.readFileSync(dirs.cache, 'utf8'));
    const age = Date.now() - saved.checkedAt;
    if (age >= 0 && age < TTL_MS && saved.architecture === architecture && typeof saved.assetReady === 'boolean') {
      checkedVersion(saved.version);
      checked = saved;
    }
  } catch {}
  if (!checked) {
    const release = await deps.latestRelease();
    checked = { checkedAt: Date.now(), version: release.version, architecture, assetReady: true };
    try { selectAsset(release, release.version, architecture); }
    catch (error) { checked.assetReady = false; checked.reason = error.message; }
    writeJson(dirs.cache, checked);
  }
  const answer = availability(current, checked.version);
  return answer.available && !checked.assetReady ?
    { ...answer, available: false, requiresManual: true, reason: checked.reason } : answer;
}

// Dependency injection is internal to tests. The executable below always uses the fixed production dependencies.
export async function applyManagedUpdate({ home, current, target, port, architecture }, deps = production) {
  const dirs = managedPaths(home);
  requirePrivateDirectory(dirs.appDir);
  requirePrivateDirectory(dirs.serviceDir);
  const lock = fs.openSync(dirs.lock, 'wx', 0o600); // never erase another update's lock on a failed open
  let work, backup, swapped = false, committed = false;
  const report = (phase, reason) => writeJson(dirs.state, { phase, target, ...(reason ? { reason } : {}), at: Date.now() });
  try {
    if (!availability(current, target).available) throw new Error('Only a newer stable version in the same major can be applied.');
    port = exactPort(port);
    requireOwnedFile(dirs.binary);
    deps.verifyService(dirs);
    deps.localVersion(dirs.binary, current);
    if (await deps.liveVersion(port) !== current) throw new Error('The current bridge is not ready on the expected port.');
    report('downloading');
    const asset = selectAsset(await deps.latestRelease(), target, architecture);
    work = fs.mkdtempSync(path.join(dirs.serviceDir, '.update-'));
    const archive = path.join(work, 'release.tar.gz');
    const staged = path.join(work, 'staged');
    await deps.downloadAsset(asset, archive);
    deps.extractBinary(archive, staged);
    const stagedFd = fs.openSync(staged, 'r+');
    try { fs.fsyncSync(stagedFd); } finally { fs.closeSync(stagedFd); }
    deps.localVersion(staged, target);
    // Recheck exactly what we are about to replace after downloading.
    deps.verifyService(dirs);
    deps.localVersion(dirs.binary, current);
    if (await deps.liveVersion(port) !== current) throw new Error('The bridge changed while downloading; no files were replaced.');
    backup = path.join(work, 'previous');
    fs.linkSync(dirs.binary, backup);
    report('restarting');
    fs.renameSync(staged, dirs.binary);
    swapped = true;
    deps.restartService();
    if (!await deps.waitForVersion(port, target)) throw new Error('The new bridge did not become ready on the expected port.');
    report('applied');
    committed = true;
    return true;
  } catch (error) {
    const base = error instanceof Error ? error.message : String(error);
    let reason = 'The existing installation was not changed.';
    if (swapped) {
      try {
        fs.renameSync(backup, dirs.binary);
        backup = undefined;
        if (await deps.liveVersion(port) !== current) deps.restartService();
        reason = await deps.waitForVersion(port, current) ?
          'The previous version was restored and verified.' : 'The previous binary was restored, but its service is not ready.';
      } catch {
        reason = 'Rollback could not be verified. Use the manual setup command.';
      }
    }
    report('failed', `${base.slice(0, 340)} ${reason}`);
    return false;
  } finally {
    try {
      // If restoration itself failed, preserve the verified previous binary for repair.
      if (work && (!swapped || !backup || committed)) fs.rmSync(work, { recursive: true, force: true });
    } finally {
      fs.closeSync(lock);
      fs.unlinkSync(dirs.lock);
    }
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [, , command, current, target, port] = process.argv;
  try {
    if (process.platform !== 'darwin') throw new Error('In-plugin installation is supported for the managed macOS service only.');
    if (command === 'check' && process.argv.length === 4) {
      console.log(JSON.stringify(await checkManagedUpdate({ home: os.homedir(), current })));
    } else if (command === 'apply' && process.argv.length === 6) {
      const ok = await applyManagedUpdate({ home: os.homedir(), current, target, port, architecture: process.arch });
      if (!ok) process.exitCode = 1;
    } else throw new Error('Invalid managed updater invocation.');
  } catch (error) {
    if (command === 'check') {
      console.log(JSON.stringify({ current, latest: null, available: false, requiresManual: false, success: false,
        reason: (error instanceof Error ? error.message : String(error)).slice(0, 340) }));
    } else {
      console.error('Managed update did not start.');
      process.exitCode = 1;
    }
  }
}
