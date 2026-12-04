const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const http = require('node:http');
const { join, resolve } = require('node:path');
const { test } = require('node:test');

test('Mermaid diagrams render safely in chat and Markdown previews', { skip: !process.env.PLAYWRIGHT_MODULE }, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const root = resolve(__dirname, '../static');
  const server = http.createServer((request, response) => {
    const path = decodeURIComponent(new URL(request.url, 'http://localhost').pathname);
    if (path === '/') {
      response.setHeader('Content-Type', 'text/html');
      response.end('<!doctype html><div id="chat"></div><div id="file-editor-preview"></div><script src="/vendor/markdown-it/markdown-it.min.js"></script><script src="/app/chat/render.js"></script><script src="/app/workspace/files.js"></script><script src="/app/workspace/git/markdown.js"></script><script src="/vendor/mermaid/mobile.js"></script>');
      return;
    }
    try {
      const file = resolve(root, '.' + path);
      if (!file.startsWith(root + '/')) throw new Error('invalid path');
      response.setHeader('Content-Type', path.endsWith('.html') ? 'text/html' : 'application/javascript');
      response.end(readFileSync(file));
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  const browser = await chromium.launch({ headless: true, ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}) });
  try {
    const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    await page.evaluate(() => {
      window.escapeHtml = (value) => String(value).replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;').replaceAll('"', '&quot;').replaceAll("'", '&#039;');
      window.qs = (selector) => document.querySelector(selector);
      window.editorText = () => '~~~Mermaid\ngraph LR\n X-->Y\n~~~';
      window.renderChatBubbleHtml = (text) => renderMarkdownLiteWithSections(text, { assistant: true }).body;
      renderChatMessageContent(document.querySelector('#chat'), '```mermaid\ngraph TD\n A-->B\n```');
      renderFileMarkdownPreview();
    });
    const frames = page.locator('iframe.mermaid-preview');
    await assert.equal(await frames.count(), 2);
    await page.waitForFunction(() => [...document.querySelectorAll('iframe')].every((frame) => frame.style.height && frame.src.startsWith('blob:')), null, { timeout: 30000 });
    for (const frame of await frames.all()) {
      assert.equal(await frame.getAttribute('sandbox'), 'allow-scripts');
      await frame.contentFrame().locator('#diagram svg').waitFor({ timeout: 30000 });
    }
    const chatFrame = frames.first().contentFrame();
    await chatFrame.locator('#diagram').focus();
    await page.keyboard.press('+');
    assert.equal(await chatFrame.locator('#diagram').getAttribute('data-zoomed'), 'true');
    await page.keyboard.press('0');
    assert.equal(await chatFrame.locator('#diagram').getAttribute('data-zoomed'), 'false');
    await chatFrame.getByText('Mermaid source').click();
    assert.match(await chatFrame.locator('#source').innerText(), /A-->B/);
    const result = await page.evaluate(() => {
      const frame = document.querySelector('#chat iframe');
      renderChatMessageContent(document.querySelector('#chat'), '```mermaid\ngraph TD\n A-->B\n```\n\nMore text');
      const preserved = frame === document.querySelector('#chat iframe') && !!frame.src;
      return { preserved, unclosed: renderMarkdownSegment('```mermaid\ngraph TD\n A-->B').includes('iframe'), normal: renderMarkdownSegment('```js\nconst a = 1;\n```').includes('markdown-code') };
    });
    assert.deepEqual(result, { preserved: true, unclosed: false, normal: true });
    const tilde = await page.evaluate(() => {
      const source = '~~~mermaid\ngraph TD\nThinking\nThinking --> Result\n~~~';
      window.editorText = () => source;
      renderChatMessageContent(document.querySelector('#chat'), source);
      renderFileMarkdownPreview();
      return [...document.querySelectorAll('iframe.mermaid-preview')].map((frame) => frame.getAttribute('data-mermaid-source'));
    });
    assert.deepEqual(tilde, ['graph TD\nThinking\nThinking --> Result\n', 'graph TD\nThinking\nThinking --> Result\n']);
    await page.locator('#chat iframe').contentFrame().locator('#diagram svg').waitFor({ timeout: 30000 });
    await page.evaluate(() => {
      window.editorText = () => '```mermaid\nnot a diagram !!!\n```';
      renderFileMarkdownPreview();
    });
    const invalid = page.locator('#file-editor-preview iframe');
    await invalid.contentFrame().locator('#error:not([hidden])').waitFor({ timeout: 30000 });
    assert.match(await invalid.contentFrame().locator('#error').innerText(), /Unable to render Mermaid/);
  } finally {
    await browser.close();
    await new Promise((done) => server.close(done));
  }
});
