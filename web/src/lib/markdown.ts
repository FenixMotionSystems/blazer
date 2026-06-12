import katex from 'katex';

export function escHtml(s: string) {
  return s.replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;');
}

export function renderMarkdown(rawText: string): string {
  let html = rawText
    .replace(/^\s*\n+/, '')
    .replace(/\n+\s*$/, '')
    .replace(/\r\n/g, '\n')
    .replace(/\n{3,}/g, '\n\n');

  // 0. Temporarily store Math Blocks
  const mathBlocks: string[] = [];

  // Display Math \[ ... \]
  html = html.replace(/\\\[([\s\S]*?)\\\]/g, (_, math) => {
    try {
      mathBlocks.push(katex.renderToString(math, { displayMode: true, throwOnError: false }));
      return `%%%MATH_${mathBlocks.length - 1}%%%`;
    } catch (e) { return _; }
  });

  // Display Math $$ ... $$
  html = html.replace(/\$\$([\s\S]*?)\$\$/g, (_, math) => {
    try {
      mathBlocks.push(katex.renderToString(math, { displayMode: true, throwOnError: false }));
      return `%%%MATH_${mathBlocks.length - 1}%%%`;
    } catch (e) { return _; }
  });

  // Inline Math \( ... \)
  html = html.replace(/\\\(([\s\S]*?)\\\)/g, (_, math) => {
    try {
      mathBlocks.push(katex.renderToString(math, { displayMode: false, throwOnError: false }));
      return `%%%MATH_${mathBlocks.length - 1}%%%`;
    } catch (e) { return _; }
  });

  // Inline Math $ ... $
  html = html.replace(/(?<!\$)\$([^$\n]+?)\$(?!\$)/g, (_, math) => {
    try {
      mathBlocks.push(katex.renderToString(math, { displayMode: false, throwOnError: false }));
      return `%%%MATH_${mathBlocks.length - 1}%%%`;
    } catch (e) { return _; }
  });

  // 1. Temporarily store Code Blocks
  const codeBlocks: string[] = [];
  html = html.replace(/```(\w+)?\n([\s\S]*?)```/g, (_, lang, code) => {
    codeBlocks.push(`<div class="pre-lang"><span>${lang || 'code'}</span><button class="code-copy" type="button" title="Copiar código" aria-label="Copiar código"><svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="13" height="13" rx="2" ry="2"></rect><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"></path></svg><span class="code-copy-label">Copiar</span></button></div><pre>${escHtml(code.trim())}</pre>`);
    return `%%%CB_${codeBlocks.length - 1}%%%`;
  });

  // 2. Temporarily store Inline Code
  const inlineCodes: string[] = [];
  html = html.replace(/`([^`\n]+)`/g, (_, code) => {
    inlineCodes.push(`<code>${escHtml(code)}</code>`);
    return `%%%IC_${inlineCodes.length - 1}%%%`;
  });

  // 3. Escape HTML to prevent injection
  html = escHtml(html);

  // 4. Parse Markdown headers, bold, italics, lists, hr, and links
  html = html
    .replace(/^### (.*$)/gim, '<h3>$1</h3>')
    .replace(/^## (.*$)/gim, '<h2>$1</h2>')
    .replace(/^# (.*$)/gim, '<h1>$1</h1>')
    .replace(/^\s*(?:-{3,}|_{3,}|\*{3,})\s*$/gim, '<hr class="md-hr">')
    .replace(/\*\*(.*?)\*\*/g, '<strong>$1</strong>')
    .replace(/\*(.*?)\*/g, '<em>$1</em>')
    .replace(/~~(.*?)~~/g, '<del>$1</del>')
    .replace(/\[(.*?)\]\((.*?)\)/g, '<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>');

  // 4.5 Tables (Find contiguous lines starting and ending with |)
  const tableRegex = /(?:^\|.*?\|(?:\n|$))+/gm;
  html = html.replace(tableRegex, (match) => {
    const rows = match.trim().split('\n');
    let table = '<div class="table-wrap"><table>';
    rows.forEach((row, idx) => {
      // ignore separator rows: |---|---|
      if (row.replace(/[\s|:\-]/g, '').length === 0) return;
      const isHeader = idx === 0;
      const cells = row.split('|').slice(1, -1);
      table += '<tr>';
      cells.forEach(cell => table += `<${isHeader ? 'th' : 'td'}>${cell.trim()}</${isHeader ? 'th' : 'td'}>`);
      table += '</tr>';
    });
    table += '</table></div>';
    return table;
  });

  // 4.6 Blocks and generic layout
  html = html
    // lists
    .replace(/^\s*[-*+] (.*$)/gim, '<ul><li>$1</li></ul>')
    .replace(/<\/ul>\n<ul>/g, '\n') // fuse consecutive lists
    // blockquotes
    .replace(/^\s*> (.*$)/gim, '<blockquote>$1</blockquote>')
    .replace(/<\/blockquote>\n<blockquote>/g, '\n')
    // new lines
    .replace(/\n\n/g, '<br><br>')
    .replace(/([^>])\n([^<])/g, '$1<br>$2');

  html = html
    .replace(/(?:<br>\s*){3,}/g, '<br><br>')
    .replace(/(<br>\s*)+(?=<h[1-3]>)/g, '')
    .replace(/(<\/h[1-3]>)(<br>\s*)+/g, '$1')
    .replace(/(<br>\s*)+(?=<blockquote>)/g, '')
    .replace(/(<\/blockquote>)(<br>\s*)+/g, '$1')
    .replace(/(<br>\s*)+(?=<ul>)/g, '')
    .replace(/(<\/ul>)(<br>\s*)+/g, '$1')
    .replace(/(<br>\s*)+(?=<div class="table-wrap">)/g, '')
    .replace(/(<\/table><\/div>)(<br>\s*)+/g, '$1')
    .replace(/(<br>\s*)+(?=<div class="pre-lang">)/g, '')
    .replace(/(<\/pre>)(<br>\s*)+/g, '$1')
    .replace(/(<br>\s*)+(?=<hr class="md-hr">)/g, '')
    .replace(/(<hr class="md-hr">)(<br>\s*)+/g, '$1');

  // 5. Restore Inline Code and Code Blocks
  html = html.replace(/%%%IC_(\d+)%%%/g, (_, idx) => inlineCodes[Number(idx)]);
  html = html.replace(/%%%CB_(\d+)%%%/g, (_, idx) => codeBlocks[Number(idx)]);

  // 6. Restore Math
  html = html.replace(/%%%MATH_(\d+)%%%/g, (_, idx) => mathBlocks[Number(idx)]);

  return html;
}
