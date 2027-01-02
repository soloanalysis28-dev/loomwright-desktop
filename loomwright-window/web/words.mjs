// One word-count source for the whole app: top bar, Home, Metrics and
// chapter lists all count through here, so they can never disagree.
// Entities (&nbsp; &amp; ...) are punctuation/space, never words.

export function countWords(text, options = {}) {
  if (!text) return 0;
  const dashSeparates = options.dashSeparatesWords !== undefined
    ? options.dashSeparatesWords
    : true;
  const source = dashSeparates
    ? String(text).replace(/[\u2010-\u2015\u2212\uFE58\uFE63\uFF0D-]+/gu, ' ')
    : String(text);
  const matches = source.match(/\S+/g);
  return matches ? matches.length : 0;
}

export function wc(html, options = {}) {
  if (!html) return 0;
  const clean = String(html).replace(/<[^>]*>/g, ' ')
    .replace(/&nbsp;/gi, ' ').replace(/&amp;/gi, '&')
    .replace(/&lt;/gi, '<').replace(/&gt;/gi, '>')
    .replace(/&quot;/gi, '"').replace(/&#39;|&apos;/gi, "'");
  return countWords(clean, options);
}

// Cached per section, keyed by the exact html counted, so an edit can
// never leave a stale count behind.
export function sectionWords(section, options = {}) {
  const html = section?.html || '';
  if (section._wcHtml !== html) {
    section._wc = wc(html, options);
    section._wcHtml = html;
  }
  return section._wc;
}

export function totalWords(sections, options = {}) {
  return (sections || []).reduce((sum, section) => sum + sectionWords(section, options), 0);
}
