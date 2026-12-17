const assert = require('node:assert/strict');
const { mkdirSync } = require('node:fs');
const { join } = require('node:path');
const { test } = require('node:test');
const { openChatScrollPage, waitForRequests } = require('./fixtures/chat-scroll-page.cjs');

test('returning to Web refreshes CLI-written transcript and preserves the draft', {
  skip: !process.env.PLAYWRIGHT_MODULE,
  timeout: 120000,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({ headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}) });
  try {
    for (const width of [1280, 390]) {
      const fixture = await openChatScrollPage(browser, { width, autoScroll: true, provider: 'codex' });
      const { page } = fixture;
      try {
        const consoleErrors = [];
        page.on('console', message => {
          if (message.type() === 'error') consoleErrors.push(message.text());
        });
        await page.locator('#chat-prompt').fill('keep this unsent draft');
        const snapshotsBeforeVisibility = fixture.snapshots().length;
        const externalMessages = [
          {
            id: 'cli-user-61', sessionId: fixture.session.id, role: 'user',
            content: 'CLI prompt while Web was hidden', timestamp: '2026-09-30T01:01:00Z',
          },
          {
            id: 'cli-assistant-62', sessionId: fixture.session.id, role: 'assistant',
            content: 'Synthetic CLI reply', timestamp: '2026-09-30T01:01:01Z',
          },
        ];
        fixture.messages.push(...externalMessages);
        fixture.session.messageCount = fixture.messages.length;

        // The visibility event is the same refresh entry point used after
        // switching back from the native CLI. The app reloads the provider
        // snapshot while its cached session object is still stale.
        await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
        await waitForRequests(fixture.snapshots, snapshotsBeforeVisibility + 1);
        await page.waitForFunction(() => {
          const text = document.querySelector('#chat-output')?.innerText || '';
          return text.includes('CLI prompt while Web was hidden') && text.includes('Synthetic CLI reply');
        });
        const latestReplyVisible = await page.locator('#chat-output [data-chat-history-key]')
          .filter({ hasText: 'Synthetic CLI reply' })
          .last()
          .evaluate(node => {
            const output = document.querySelector('#chat-output');
            const message = node.getBoundingClientRect();
            const viewport = output.getBoundingClientRect();
            return message.bottom > viewport.top && message.top < viewport.bottom;
          });

        const result = await page.evaluate(() => ({
          sessionId: state.chatSessionId,
          draft: document.querySelector('#chat-prompt')?.value,
          rows: [...document.querySelectorAll('#chat-output [data-chat-history-key]')].map(node => ({
            key: node.dataset.chatHistoryKey,
            text: node.innerText,
          })),
        }));
        assert.equal(result.sessionId, fixture.session.id, 'refresh keeps the canonical Workbench session selected');
        assert.equal(result.draft, 'keep this unsent draft', 'refresh preserves unsent composer text');
        assert.equal(latestReplyVisible, true, 'the latest CLI reply is visible after the refresh');
        assert.deepEqual(result.rows.slice(-2).map(row => row.text.includes('CLI prompt while Web was hidden')),
          [true, false], 'the new user turn precedes the CLI reply');
        assert.equal(result.rows.filter(row => row.text.includes('CLI prompt while Web was hidden')).length, 1);
        assert.equal(result.rows.filter(row => row.text.includes('Synthetic CLI reply')).length, 1);
        assert.deepEqual(fixture.errors, [], 'the browser reports no page errors or blocked external requests');
        assert.deepEqual(consoleErrors, [], 'the browser console reports no errors');
        assert.ok(
          fixture.snapshots().length >= snapshotsBeforeVisibility + 1,
          'returning to the visible page makes a fresh transcript snapshot request',
        );
        if (process.env.IOWB_HANDOFF_ARTIFACTS) {
          mkdirSync(process.env.IOWB_HANDOFF_ARTIFACTS, { recursive: true });
          await page.screenshot({
            path: join(process.env.IOWB_HANDOFF_ARTIFACTS, `web-cli-return-${width}.png`),
            fullPage: true,
          });
        }
      } finally {
        await fixture.close();
      }
    }
  } finally {
    await browser.close();
  }
});
