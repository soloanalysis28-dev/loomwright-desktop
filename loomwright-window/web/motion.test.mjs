import assert from 'node:assert/strict';
import test from 'node:test';
import { MOTION, directionFor, icon, iconNames, prefersReducedMotion, shouldUseLiteMotion, staggerDelay } from './motion.mjs';

test('view direction follows nav order', () => {
  assert.equal(directionFor('home', 'write'), 1);
  assert.equal(directionFor('write', 'home'), -1);
  assert.equal(directionFor('home', 'home'), 1);
  assert.equal(directionFor('nope', 'home'), 1);
});

test('stagger delay is capped so big books do not crawl', () => {
  assert.equal(staggerDelay(0), 0);
  assert.equal(staggerDelay(1), MOTION.staggerStep);
  assert.equal(staggerDelay(500), MOTION.staggerCap * MOTION.staggerStep);
  assert.equal(staggerDelay(-3), 0);
  assert.equal(staggerDelay(Number.NaN), 0);
});

test('every icon is the same 24-grid, 1.8-stroke, round-cap set', () => {
  assert.ok(iconNames().length >= 10);
  for (const name of iconNames()) {
    const svg = icon(name);
    assert.match(svg, /viewBox="0 0 24 24"/, name);
    assert.match(svg, /stroke-width="1\.8"/, name);
    assert.match(svg, /stroke-linecap="round"/, name);
    assert.match(svg, /aria-hidden="true"/, name);
  }
  assert.equal(icon('does-not-exist'), '');
});

test('reduced motion is read from the window and defaults safely', () => {
  assert.equal(prefersReducedMotion({ matchMedia: () => ({ matches: true }) }), true);
  assert.equal(prefersReducedMotion({ matchMedia: () => ({ matches: false }) }), false);
  assert.equal(prefersReducedMotion({}), false);
});

test('lite motion kicks in only on consistently slow frames', () => {
  assert.equal(shouldUseLiteMotion(Array(30).fill(16)), false);
  assert.equal(shouldUseLiteMotion(Array(30).fill(40)), true);
  assert.equal(shouldUseLiteMotion([16, 16, 90]), false); // too few samples
  assert.equal(shouldUseLiteMotion([...Array(20).fill(16), ...Array(15).fill(50)]), true);
  assert.equal(shouldUseLiteMotion([]), false);
  assert.equal(shouldUseLiteMotion(null), false);
});
