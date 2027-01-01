import assert from 'node:assert/strict';
import test from 'node:test';
import { MOTION, directionFor, icon, iconNames, prefersReducedMotion, staggerDelay } from './motion.mjs';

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
