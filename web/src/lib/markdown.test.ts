import { test, expect } from 'bun:test';
import { renderMarkdown } from './markdown';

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
