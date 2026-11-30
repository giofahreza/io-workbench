const assert = require('node:assert/strict');
const { test } = require('node:test');
const { openChatScrollPage } = require('./fixtures/chat-scroll-page.cjs');

test('live chat batches rendering and cache persistence, and reconciles after socket lag', {
  skip: !process.env.PLAYWRIGHT_MODULE,
  timeout: 30000,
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
    fixture.session.active = true;
    fixture.send({ type: 'session_status', status: 'running' });
    await page.waitForFunction(() => chatSessionIsLive(state.chatSessionId));
    await page.evaluate(() => {
      window.__performanceTest = { renders: 0, writes: 0 };
      const render = renderLiveChat;
      window.renderLiveChat = (...args) => { window.__performanceTest.renders += 1; return render(...args); };
      const persist = persistChatTranscriptCache;
      window.persistChatTranscriptCache = (...args) => { window.__performanceTest.writes += 1; return persist(...args); };
    });
    for (let index = 0; index < 40; index += 1) {
      fixture.send({ type: 'output', content: ` part-${index}`, done: false });
    }
    await page.waitForFunction(() => state.chatBuffer.includes('part-39'));
    await page.waitForFunction(() => chatStream.text?.textContent.includes('part-39'));
    const rendering = await page.evaluate(() => ({ ...window.__performanceTest, text: chatStream.text.textContent }));
    assert.ok(rendering.renders < 20, `expected batched rendering, got ${rendering.renders}`);
    for (let index = 0; index < 40; index += 1) assert.ok(rendering.text.includes(`part-${index}`));

    await page.evaluate(() => {
      const session = { id: 'background-performance', provider: 'claude', projectPath: '/synthetic/project' };
      state.sessions.push(session);
      rememberCurrentChatSession({ sessionId: session.id, session, messages: [], live: true });
      for (let index = 0; index < 40; index += 1) {
        rememberBackgroundChatOutput({ sessionId: session.id, provider: 'claude', content: 'x', done: false });
      }
    });
    await page.waitForTimeout(700);
    const cache = await page.evaluate(() => ({
      writes: window.__performanceTest.writes,
      buffer: cachedChatSession('background-performance')?.streamingBuffer,
      persisted: JSON.parse(localStorage.getItem(CHAT_TRANSCRIPT_CACHE_KEY)),
    }));
    assert.ok(cache.writes <= 2, `expected coalesced writes, got ${cache.writes}`);
    assert.equal(cache.buffer, 'x'.repeat(40));
    assert.equal(cache.persisted.entries.find(entry => entry.sessionId === 'background-performance').streamingBuffer, 'x'.repeat(40));
    const bounded = await page.evaluate(() => {
      const raw = { key: 'large', sessionId: 'large', messages: Array.from({ length: 60 }, (_, index) => ({
        id: `message-${index}`, role: 'assistant', content: '🙂'.repeat(2500),
      })) };
      const entry = boundedChatCacheEntry(raw);
      const entries = boundedChatTranscriptCacheEntries(Array.from({ length: 16 }, (_, index) => ({
        ...raw, key: `key-${index}`, sessionId: `session-${index}`,
      })));
      return { entryBytes: serializedChatCacheStorageBytes(entry), offset: entry.offset,
        last: entry.messages.at(-1)?.id,
        totalBytes: serializedChatCacheStorageBytes({ version: CHAT_TRANSCRIPT_CACHE_VERSION, entries }) };
    });
    assert.ok(bounded.entryBytes <= 256 * 1024);
    assert.ok(bounded.totalBytes <= 3 * 1024 * 1024);
    assert.ok(bounded.offset > 0);
    assert.equal(bounded.last, 'message-59');

    const before = fixture.snapshots().length;
    await page.evaluate(() => { state.ws._iowbLastPong = Date.now(); startChatActivityPoll(); });
    await page.waitForTimeout(2300);
    assert.equal(fixture.snapshots().length, before, 'healthy socket avoids the two-second poll');
    fixture.send({ type: 'error', sessionId: null, message: 'websocket client fell behind' });
    await page.waitForFunction(() => state.ws._iowbLastPong === 0);
    await page.waitForTimeout(350);
    assert.ok(fixture.snapshots().length > before, 'lag forces immediate reconciliation');
  } finally {
    await fixture.close();
    await browser.close();
  }
});

test('unchanged snapshots do not redraw the sidebar, but changed session metadata does', {
  skip: !process.env.PLAYWRIGHT_MODULE,
  timeout: 30000,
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
    await page.evaluate(async () => {
      await loadChatHistoryForSession(state.chatSessionId);
      window.__sidebarDraws = 0;
      const original = renderSidebarProjects;
      window.renderSidebarProjects = (...args) => { window.__sidebarDraws += 1; return original(...args); };
      await loadChatHistoryForSession(state.chatSessionId);
    });
    assert.equal(await page.evaluate(() => window.__sidebarDraws), 0);
    fixture.session.title = 'Changed title';
    await page.evaluate(() => loadChatHistoryForSession(state.chatSessionId));
    assert.ok(await page.evaluate(() => window.__sidebarDraws) > 0);
  } finally {
    await fixture.close();
    await browser.close();
  }
});
