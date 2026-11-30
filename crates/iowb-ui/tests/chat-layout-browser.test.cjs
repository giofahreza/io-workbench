const assert = require('node:assert/strict');
const { test } = require('node:test');
const { openChatScrollPage } = require('./fixtures/chat-scroll-page.cjs');

test('chat text and assistant footer stay readable at narrow and desktop widths', {
  skip: !process.env.PLAYWRIGHT_MODULE,
  timeout: 60000,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}),
  });
  try {
    for (const width of [320, 390, 1280]) {
      const fixture = await openChatScrollPage(browser, { width });
      try {
        const result = await fixture.page.evaluate(() => {
          const assistant = document.querySelector('#chat-output .chat-line-assistant[data-chat-history-key]');
          const user = document.querySelector('#chat-output .chat-line-user[data-chat-history-key]');
          const footer = assistant.querySelector(':scope > .chat-line-footer');
          const actions = assistant.querySelector(':scope > .chat-line-actions-assistant');
          footer.querySelector('.chat-line-footer-details-preview').textContent = 'very-long-model-name '.repeat(50);
          const body = assistant.querySelector(':scope > .chat-line-text');
          const pre = document.createElement('pre');
          pre.className = 'markdown-code';
          pre.textContent = 'one\n  two';
          body.append(pre);
          const footerRect = footer.getBoundingClientRect();
          const actionRect = actions.getBoundingClientRect();
          const rowRect = assistant.getBoundingClientRect();
          return {
            assistantWhiteSpace: getComputedStyle(body).whiteSpace,
            userWhiteSpace: getComputedStyle(user.querySelector('.chat-line-text')).whiteSpace,
            codeWhiteSpace: getComputedStyle(pre).whiteSpace,
            footerCenter: (footerRect.top + footerRect.bottom) / 2,
            actionsCenter: (actionRect.top + actionRect.bottom) / 2,
            footerRight: footerRect.right,
            actionsLeft: actionRect.left,
            actionsRight: actionRect.right,
            rowRight: rowRect.right,
          };
        });
        assert.equal(result.assistantWhiteSpace, 'normal');
        assert.equal(result.userWhiteSpace, 'normal');
        assert.notEqual(result.codeWhiteSpace, 'normal');
        assert.ok(Math.abs(result.footerCenter - result.actionsCenter) < 1, JSON.stringify(result));
        assert.ok(result.footerRight <= result.actionsLeft && result.actionsRight <= result.rowRight, JSON.stringify(result));
        await fixture.page.locator('#chat-output .chat-line-assistant[data-chat-history-key] [data-chat-line-footer-details]').first().click();
        assert.equal(await fixture.page.locator('#chat-metadata-modal').count(), 1);
        assert.deepEqual(fixture.errors, []);
      } finally {
        await fixture.close();
      }
    }
  } finally {
    await browser.close();
  }
});
