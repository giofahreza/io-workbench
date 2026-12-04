const assert = require('node:assert/strict');
const { test } = require('node:test');
const { openChatScrollPage } = require('./fixtures/chat-scroll-page.cjs');


test('prompt editing fetches only through the selected boundary and preserves the visible source window', {
  skip: !process.env.PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}),
  });
  const fixture = await openChatScrollPage(browser);
  const { page } = fixture;
  try {
    await fixture.stopPolling();
    const historyCount = await page.locator('[data-chat-history-key]').count();
    fixture.hold('edit-prefix');
    await page.evaluate(() => {
      const button = document.querySelector('[data-chat-edit-from-here="m58"]');
      if (!button) throw new Error('Expected selected user prompt in the loaded tail');
      window.__editPromise = editChatFromHere('m58', button).catch(error => {
        window.__editError = error.message;
      });
    });
    await page.waitForFunction(() => state.chatEditFromHere.loading === true);
    await fixture.waitForRequests(() => fixture.editPrefixRequests(), 1);
    assert.equal(fixture.editPrefixRequests().length, 1);
    assert.equal(await page.locator('#chat-prompt').isDisabled(), true);
    assert.equal(await page.locator('#chat-prompt').getAttribute('placeholder'), 'Loading prompt to edit');
    assert.equal(await page.locator('[data-chat-history-key]').count(), historyCount);
    assert.match(await page.locator('#chat-output').innerText(), /Synthetic message 59/);
    fixture.release('edit-prefix');
    await page.waitForFunction(() => state.chatEditFromHere.staged !== null);
    assert.equal(await page.evaluate(() => chatHistoryWindow.messages.length), 58);
    assert.equal(await page.evaluate(() => state.chatEditFromHere.staged.sourceHistory.messages.length), historyCount);
    assert.equal(fixture.olderRequests().length, 1, 'edit does not page through full history');
    assert.match(fixture.editPrefixRequests()[0].query, /through_message_id=m58/);

    await page.evaluate(() => cancelStagedChatEdit());
    assert.equal(await page.evaluate(() => chatHistoryWindow.messages.length), historyCount);
    assert.match(await page.locator('#chat-output').innerText(), /Synthetic message 59/);
    assert.equal(await page.evaluate(() => window.__editError || ''), '');
    assert.deepEqual(fixture.errors, []);
  } finally {
    await fixture.close();
    await browser.close();
  }
});
