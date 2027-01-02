import test from 'node:test';
import assert from 'node:assert/strict';
import { countWords, sectionWords, totalWords, wc } from './words.mjs';

test('top bar total and metrics chapter sum agree on one fixture', () => {
  const sections = [
    { id: 1, html: '<p>Leo ran&nbsp;fast.</p><p>Fish &amp; chips — well-known.</p>' },
    { id: 2, html: '<h2>Chapter Two</h2><p>It&rsquo;s &quot;done&quot;.</p>' },
    { id: 3, html: '' },
  ];
  const metricsSum = sections.reduce((sum, s) => sum + sectionWords(s), 0);
  assert.equal(totalWords(sections), metricsSum);
  assert.equal(wc(sections[0].html), 8); // Leo ran fast. Fish & chips well known.
});

test('entities are not words and edits invalidate the cache', () => {
  const section = { id: 1, html: '<p>one&nbsp;two</p>' };
  assert.equal(sectionWords(section), 2);
  section.html = '<p>one&nbsp;two three</p>';
  assert.equal(sectionWords(section), 3);
  assert.equal(countWords('a—b'), 2);
  assert.equal(countWords('a—b', { dashSeparatesWords: false }), 1);
});
