import assert from 'node:assert/strict';
import test from 'node:test';
import { checksumFor, compareVersions, formatBytes, isNewerVersion, parseRelease, parseVersion, updateActionsForPhase } from './update.mjs';

test('version compare handles the Loomwright scheme', () => {
  assert.deepEqual(parseVersion('v1.6.2'), [1, 6, 2]);
  assert.deepEqual(parseVersion('1.6.0.9'), [1, 6, 0, 9]);
  assert.equal(parseVersion('banana'), null);
  assert.equal(compareVersions('1.6.1', '1.6.0.9'), 1);
  assert.equal(compareVersions('1.6.2', '1.6.1'), 1);
  assert.equal(compareVersions('1.7', '1.6.9'), 1);
  assert.equal(compareVersions('1.7', '1.7.0.0'), 0);
  assert.equal(compareVersions('v1.6.2', '1.6.2'), 0);
  assert.equal(compareVersions('1.6.0.9', '1.6.1'), -1);
  assert.equal(isNewerVersion('1.6.2', '1.6.1'), true);
  assert.equal(isNewerVersion('1.6.0.9', '1.6.2'), false);
});

const RELEASE_FIXTURE = {
  tag_name: 'v1.6.2',
  name: 'Loomwright 1.6.2',
  draft: false,
  html_url: 'https://github.com/soloanalysis28-dev/loomwright-desktop/releases/tag/v1.6.2',
  published_at: '2027-01-02T10:00:00Z',
  assets: [
    { name: 'Loomwright-Setup-1.6.2.msi', size: 8200000, browser_download_url: 'https://github.com/soloanalysis28-dev/loomwright-desktop/releases/download/v1.6.2/Loomwright-Setup-1.6.2.msi' },
    { name: 'Loomwright-Setup-1.6.2.exe', size: 8000000, browser_download_url: 'https://github.com/soloanalysis28-dev/loomwright-desktop/releases/download/v1.6.2/Loomwright-Setup-1.6.2.exe' },
    { name: 'checksums.txt', size: 180, browser_download_url: 'https://github.com/soloanalysis28-dev/loomwright-desktop/releases/download/v1.6.2/checksums.txt' },
  ],
};

test('release fixture parses to the EXE installer plus checksums', () => {
  const release = parseRelease(RELEASE_FIXTURE);
  assert.equal(release.version, '1.6.2');
  assert.equal(release.installerName, 'Loomwright-Setup-1.6.2.exe');
  assert.equal(release.installerSize, 8000000);
  assert.match(release.checksumsUrl, /checksums\.txt$/);
  assert.equal(parseRelease({ ...RELEASE_FIXTURE, draft: true }), null);
  assert.equal(parseRelease({ tag_name: 'v9.9.9', assets: [] }), null);
  assert.equal(parseRelease(null), null);
});

test('checksum lookup reads sha256sum format', () => {
  const hash = 'a'.repeat(64);
  const text = `${'b'.repeat(64)}  Loomwright-Setup-1.6.2.msi\n${hash} *Loomwright-Setup-1.6.2.exe\n`;
  assert.equal(checksumFor(text, 'Loomwright-Setup-1.6.2.exe'), hash);
  assert.equal(checksumFor(text, 'missing.exe'), '');
  assert.equal(formatBytes(8000000), '7.6 MB');
});

test('update buttons follow one-action-per-state sequence', () => {
  const visible = (phase) => Object.entries(updateActionsForPhase(phase))
    .filter(([k, v]) => k !== 'checkLabel' && v).map(([k]) => k);
  assert.deepEqual(visible('idle'), ['check']);
  assert.deepEqual(visible('checking'), []);
  assert.deepEqual(visible('available'), ['download']);
  assert.deepEqual(visible('downloading'), ['cancel']);
  assert.deepEqual(visible('verifying'), []);
  assert.deepEqual(visible('ready'), ['install']);
  assert.deepEqual(visible('up-to-date'), ['check']);
  assert.equal(updateActionsForPhase('up-to-date').checkLabel, 'Check again');
  assert.deepEqual(visible('error'), ['check']);
  assert.equal(updateActionsForPhase('error').checkLabel, 'Try again');
  assert.deepEqual(visible('nonsense'), ['check']);
});
