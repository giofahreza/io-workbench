const assert = require('node:assert/strict');
const { test } = require('node:test');
const { openChatScrollPage } = require('./fixtures/chat-scroll-page.cjs');


test('deletion shows row progress, keeps chat history readable, and restores the row on failure', {
  skip: !process.env.PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}),
  });
  const fixture = await openChatScrollPage(browser);
  const { page, session } = fixture;
  try {
    await fixture.stopPolling();
    await page.evaluate(path => {
      state.expandedProjectPaths.add(path);
      renderSidebarProjects();
      renderSidebarSessions();
    }, session.projectPath);
    const row = page.locator(`[data-sidebar-session-card="${session.id}"]`);
    const deleteButton = row.locator('[data-sidebar-session-delete]');
    const historyCount = await page.locator('[data-chat-history-key]').count();

    fixture.hold('delete');
    await page.evaluate(() => {
      window.confirm = () => true;
      window.__deletePromise = deleteChatSession(state.chatSessionId, '', document.querySelector('[data-sidebar-session-delete]'))
        .catch(() => {});
    });
    await page.waitForFunction(id => state.deletingChatSessions.has(id), session.id);
    assert.equal(await row.count(), 1);
    assert.equal(await deleteButton.isDisabled(), true);
    assert.match(await row.getAttribute('class'), /is-deleting/);
    assert.equal(await deleteButton.getAttribute('title'), 'Deleting…');
    assert.equal(await page.locator('[data-chat-history-key]').count(), historyCount);
    assert.match(await page.locator('#chat-output').innerText(), /Synthetic message 59/);
    fixture.release('delete');
    await page.waitForFunction(id => !document.querySelector(`[data-sidebar-session-card="${id}"]`), session.id);
    assert.equal(await deleteButton.count(), 0);

    fixture.addSession('delete-failure');
    await page.evaluate(() => {
      const session = { id: 'delete-failure', title: 'Synthetic delete-failure', provider: 'claude', projectPath: '/synthetic/project', messageCount: 6, active: false };
      state.sessions.push(session);
      state.projects[0].sessions.push(session);
      renderSidebarProjects();
      renderSidebarSessions();
    });
    fixture.setDeleteStatus(500);
    fixture.hold('delete');
    await page.evaluate(() => {
      window.confirm = () => true;
      window.__deleteFailurePromise = deleteChatSession('delete-failure', '', document.querySelector('[data-sidebar-session-delete="delete-failure"]'))
        .catch(() => {});
    });
    await page.waitForFunction(() => document.querySelector('[data-sidebar-session-delete="delete-failure"]')?.disabled === true);
    fixture.release('delete');
    await page.waitForFunction(() => document.querySelector('[data-sidebar-session-delete="delete-failure"]')?.disabled === false);
    assert.ok(await page.locator('[data-sidebar-session-card="delete-failure"]').count());
    assert.deepEqual(fixture.errors, []);
  } finally {
    await fixture.close();
    await browser.close();
  }
});
