import { test, expect } from 'bun:test';
import { renderMarkdown, escHtml } from './markdown';

test('renders #### as an h4 heading', () => {
  const html = renderMarkdown('#### Section title');
  expect(html).toContain('<h4>Section title</h4>');
  expect(html).not.toContain('####');
});

test('renders ##### as an h5 heading', () => {
  const html = renderMarkdown('##### Sub-section');
  expect(html).toContain('<h5>Sub-section</h5>');
  expect(html).not.toContain('#####');
});

test('renders ###### as an h6 heading', () => {
  const html = renderMarkdown('###### Tiny heading');
  expect(html).toContain('<h6>Tiny heading</h6>');
  expect(html).not.toContain('######');
});

test('renders a blockquote line as <blockquote>', () => {
  const html = renderMarkdown('> a quoted line');
  expect(html).toContain('<blockquote>a quoted line</blockquote>');
});

// --- Feature 1: task list checkboxes ---
test('renders an unchecked task item', () => {
  const html = renderMarkdown('- [ ] pending task');
  expect(html).toContain('type="checkbox"');
  expect(html).toContain('disabled');
  expect(html).not.toContain('checked');
  expect(html).toContain('pending task');
});

test('renders a checked task item (lowercase x)', () => {
  const html = renderMarkdown('- [x] done task');
  expect(html).toContain('type="checkbox"');
  expect(html).toContain('checked');
  expect(html).toContain('done task');
});

test('renders a checked task item (uppercase X)', () => {
  const html = renderMarkdown('- [X] done task');
  expect(html).toContain('checked');
  expect(html).toContain('done task');
});

test('a plain bullet stays a normal bullet, not a task item', () => {
  const html = renderMarkdown('- normal bullet');
  expect(html).toContain('<li>normal bullet</li>');
  expect(html).not.toContain('checkbox');
});

// --- Feature 2: highlight / mark ---
test('renders ==text== as <mark>', () => {
  const html = renderMarkdown('this is ==highlighted== text');
  expect(html).toContain('<mark>highlighted</mark>');
});

test('does not mark across empty content', () => {
  const html = renderMarkdown('a==b');
  expect(html).not.toContain('<mark>');
});

// --- Feature 3: images ---
test('renders an image with a normal url', () => {
  const html = renderMarkdown('![a cat](https://example.com/cat.png)');
  expect(html).toContain('<img');
  expect(html).toContain('src="https://example.com/cat.png"');
  expect(html).toContain('alt="a cat"');
  expect(html).not.toContain('<a ');
});

test('neutralizes a javascript: image url via safeUrl', () => {
  const html = renderMarkdown('![x](javascript:alert(1))');
  expect(html).not.toContain('javascript:');
  expect(html).toContain('src="#"');
});

// --- XSS: attribute-injection via unescaped quotes (escHtml used for href/src/alt) ---
test('escHtml escapes double and single quotes', () => {
  expect(escHtml('a"b')).toBe('a&quot;b');
  expect(escHtml("a'b")).toBe('a&#39;b');
});

test('a link URL cannot break out of the href attribute', () => {
  const html = renderMarkdown('[x](http://a" onmouseover="alert(1))');
  // The bare `"` that would close href="…" and inject an event handler must be
  // encoded — the raw breakout sequence must not survive to the DOM.
  expect(html).not.toContain('" onmouseover="');
});

test('an image alt cannot break out of the alt attribute', () => {
  const html = renderMarkdown('![x" onerror="alert(1)](http://ok/img.png)');
  expect(html).not.toContain('" onerror="');
});

// --- Feature 4: auto-links ---
test('linkifies a bare http url in angle brackets', () => {
  const html = renderMarkdown('visit <https://example.com> now');
  expect(html).toContain('href="https://example.com"');
  expect(html).toContain('target="_blank"');
  expect(html).not.toContain('&lt;https');
});

test('linkifies an email in angle brackets as mailto', () => {
  const html = renderMarkdown('mail <user@example.com> please');
  expect(html).toContain('href="mailto:user@example.com"');
});

test('does not linkify a bare tag like <div>', () => {
  const html = renderMarkdown('a <div> tag');
  expect(html).not.toContain('<a ');
  expect(html).toContain('&lt;div&gt;');
});

// --- Feature 5: backslash escapes ---
test('escapes \\* so it is a literal asterisk, not italic', () => {
  const html = renderMarkdown('\\*not italic\\*');
  expect(html).toContain('*not italic*');
  expect(html).not.toContain('<em>');
});

test('escapes double backslash to a single literal backslash', () => {
  const html = renderMarkdown('\\\\');
  expect(html).toContain('\\');
});

test('escapes \\# so it is not a heading', () => {
  const html = renderMarkdown('\\# not a heading');
  expect(html).toContain('# not a heading');
  expect(html).not.toContain('<h1>');
});

// --- Run button on runnable code blocks (ChatGPT-style "Ejecutar") ---
test('a python block gets a run button tagged with its engine', () => {
  const html = renderMarkdown('```python\nprint("hola")\n```');
  expect(html).toContain('class="code-run"');
  expect(html).toContain('data-lang="python"');
});

test('js-family blocks get the run button normalised to js', () => {
  expect(renderMarkdown('```js\nconsole.log(1)\n```')).toContain('data-lang="js"');
  expect(renderMarkdown('```javascript\nconsole.log(1)\n```')).toContain('data-lang="js"');
});

test('non-runnable blocks do not get a run button', () => {
  expect(renderMarkdown('```rust\nfn main() {}\n```')).not.toContain('code-run');
  expect(renderMarkdown('```\nplain\n```')).not.toContain('code-run');
});

test('the run button never replaces the copy button', () => {
  const html = renderMarkdown('```python\nprint(1)\n```');
  expect(html).toContain('code-copy');
  expect(html).toContain('code-run');
});
