const assert = require('node:assert/strict');
const { test } = require('node:test');
const { openChatScrollPage, waitForRequests } = require('./fixtures/chat-scroll-page.cjs');

test('new-chat history reconciliation waits for a provisional session to persist', {
  skip: !process.env.PLAYWRIGHT_MODULE,
  timeout: 120000,
}, async t => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}),
  });
  t.after(() => browser.close());

  for (const width of [390, 1280]) {
    await t.test(`${width}px`, { timeout: 30000 }, async () => {
      const fixture = await openChatScrollPage(browser, { width });
      try {
        const sessionId = `local-provisional-${width}`;
        fixture.markSessionMissing(sessionId);
        await fixture.page.evaluate(id => {
          state.chatSessionId = id;
          state.pendingChatSessionId = '';
          state.chatSetupAttempt = {
            sessionId: id, requestId: `setup-${id}`, draft: 'Write 1-50',
            projectPath: '/synthetic/project', handled: false,
          };
          state.currentSession = { provider: 'claude', sessionId: id };
          rememberCurrentChatSession({ sessionId: id, live: true, status: 'running' });
        }, sessionId);

        await fixture.page.evaluate(id => Promise.all([
          loadChatHistoryForSession(id),
          new Promise(resolve => {
            scheduleChatReconciliation(id);
            window.setTimeout(resolve, 50);
          }),
        ]), sessionId);
        assert.equal(fixture.sessionSnapshots(sessionId).length, 0,
          'no snapshot request is sent while the new session is still provisional');
        assert.equal(await fixture.page.locator('body').innerText().then(text => text.includes('Could not load chat history')), false,
          'the UI does not show a false history error');

        const conversation = fixture.addSession(sessionId, 6);
        fixture.send({ type: 'session_status', sessionId, provider: 'claude', status: 'running' });
        await fixture.page.waitForFunction(() => state.chatSetupAttempt === null);
        await fixture.page.evaluate(id => scheduleChatReconciliation(id), sessionId);
        await waitForRequests(() => fixture.sessionSnapshots(sessionId), 1);
        await fixture.page.waitForFunction(id => chatHistoryWindow.sessionId === id
          && chatHistoryWindow.messages.length === 6, sessionId);
        assert.deepEqual(
          await fixture.page.locator('#chat-output [data-chat-history-key]').evaluateAll(nodes =>
            nodes.map(node => node.dataset.chatHistoryKey)),
          conversation.messages.map(message => message.id),
          'history reconciliation resumes after the session is persisted',
        );
        assert.deepEqual(fixture.errors, [], 'no browser runtime or resource errors');
      } finally {
        await fixture.close();
      }
    });
  }
});
