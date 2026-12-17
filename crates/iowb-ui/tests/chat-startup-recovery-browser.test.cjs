const assert = require('node:assert/strict');
const { test } = require('node:test');
const { openChatScrollPage } = require('./fixtures/chat-scroll-page.cjs');

test('startup retries transient auth network failures and restores chat once the server returns', {
  skip: !process.env.PLAYWRIGHT_MODULE,
  timeout: 120000,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({ headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}) });
  try {
    for (const width of [1280, 390]) {
      const fixture = await openChatScrollPage(browser, { width, authStatusFailures: 2 });
      const { page } = fixture;
      try {
        assert.equal(
          fixture.requests.filter(request => request.path === '/api/auth/status').length,
          3,
          'startup retries twice, then continues when auth status is available',
        );
        const historyKeys = await page.locator('#chat-output [data-chat-history-key]').evaluateAll(
          nodes => nodes.map(node => node.dataset.chatHistoryKey),
        );
        assert.equal(historyKeys.length, 30, 'the selected conversation is restored');
        assert.equal(new Set(historyKeys).size, historyKeys.length, 'restored messages are not duplicated');
        assert.equal(await page.evaluate(() => state.ws?.readyState), 1, 'the websocket reconnects');
        assert.deepEqual(fixture.errors, [], 'transient startup failures do not leave runtime errors');
      } finally {
        await fixture.close();
      }
    }
  } finally {
    await browser.close();
  }
});
