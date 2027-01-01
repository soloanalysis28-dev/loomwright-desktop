// In-app update helpers. The desktop server does the actual checking,
// downloading and checksum verification (the page itself cannot reach
// GitHub); these pure helpers mirror its version rules for display and
// are unit-tested against a release fixture in update.test.mjs.

export const RELEASES_PAGE = 'https://github.com/soloanalysis28-dev/loomwright-desktop/releases';

// "v1.6.2" / "1.6.0.9" -> [1,6,2] / [1,6,0,9]; null when unparsable.
export function parseVersion(value) {
  const match = String(value ?? '').trim().match(/^v?(\d+(?:\.\d+){1,5})$/i);
  if (!match) return null;
  return match[1].split('.').map((part) => Number(part));
}

// -1, 0 or 1. Missing parts count as zero, so 1.6.1 > 1.6.0.9 and
// 1.7 == 1.7.0.0. Unparsable versions sort below parsable ones.
export function compareVersions(a, b) {
  const left = parseVersion(a);
  const right = parseVersion(b);
  if (!left && !right) return 0;
  if (!left) return -1;
  if (!right) return 1;
  const length = Math.max(left.length, right.length);
  for (let i = 0; i < length; i += 1) {
    const diff = (left[i] || 0) - (right[i] || 0);
    if (diff !== 0) return diff > 0 ? 1 : -1;
  }
  return 0;
}

export function isNewerVersion(candidate, current) {
  return compareVersions(candidate, current) > 0;
}

// Shape a GitHub "latest release" API response into what the update card
// needs, or null when it carries no usable Windows installer.
export function parseRelease(release) {
  if (!release || typeof release !== 'object') return null;
  const version = String(release.tag_name || '').replace(/^v/i, '');
  if (!parseVersion(version) || release.draft) return null;
  const assets = Array.isArray(release.assets) ? release.assets : [];
  const installer = assets.find((asset) =>
    /^Loomwright-Setup-[\d.]+\.exe$/i.test(asset?.name || '') &&
    String(asset?.browser_download_url || '').startsWith('https://github.com/'));
  if (!installer) return null;
  const checksums = assets.find((asset) => asset?.name === 'checksums.txt');
  return {
    version,
    name: release.name || `Loomwright ${version}`,
    notesUrl: release.html_url || RELEASES_PAGE,
    installerName: installer.name,
    installerUrl: installer.browser_download_url,
    installerSize: Number(installer.size) || 0,
    checksumsUrl: checksums?.browser_download_url || '',
    publishedAt: release.published_at || '',
  };
}

// checksums.txt lines look like "<sha256>  Loomwright-Setup-1.6.2.exe"
// (sha256sum format, optionally with a leading * on the filename).
export function checksumFor(text, fileName) {
  for (const line of String(text ?? '').split(/\r?\n/)) {
    const match = line.trim().match(/^([a-f0-9]{64})\s+\*?(.+)$/i);
    if (match && match[2].trim() === fileName) return match[1].toLowerCase();
  }
  return '';
}

// One primary action per update state, in Halo's sequence: check first,
// then download appears, then cancel while downloading, then restart once
// downloaded and verified. Buttons outside the current state are not
// rendered at all (hidden), never just greyed out in the same space.
export function updateActionsForPhase(phase) {
  switch (phase) {
    case 'checking':
    case 'verifying':
      return { check: false, download: false, cancel: false, install: false, checkLabel: 'Check for updates' };
    case 'available':
      return { check: false, download: true, cancel: false, install: false, checkLabel: 'Check for updates' };
    case 'downloading':
      return { check: false, download: false, cancel: true, install: false, checkLabel: 'Check for updates' };
    case 'ready':
      return { check: false, download: false, cancel: false, install: true, checkLabel: 'Check for updates' };
    case 'up-to-date':
      return { check: true, download: false, cancel: false, install: false, checkLabel: 'Check again' };
    case 'error':
      return { check: true, download: false, cancel: false, install: false, checkLabel: 'Try again' };
    default: // idle / unknown
      return { check: true, download: false, cancel: false, install: false, checkLabel: 'Check for updates' };
  }
}

export function formatBytes(bytes) {
  const value = Number(bytes) || 0;
  if (value < 1024) return `${value} B`;
  if (value < 1024 * 1024) return `${(value / 1024).toFixed(0)} KB`;
  return `${(value / (1024 * 1024)).toFixed(1)} MB`;
}
