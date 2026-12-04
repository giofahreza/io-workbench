const assert = require('node:assert/strict');
const { test } = require('node:test');
const { openChatScrollPage } = require('./fixtures/chat-scroll-page.cjs');

async function openFollowUpMenu(page) {
  await page.locator('#chat-submit').click();
  await page.locator('#chat-send-options').waitFor({ state: 'visible' });
}

test('running chats queue the next prompt, keep Stop separate, and clear drafts only after confirmation', {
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
    await fixture.startStream();

    await page.locator('#chat-prompt').fill('follow up while running');
    await openFollowUpMenu(page);
    assert.equal(await page.locator('#chat-steer').count(), 0, 'there is only one send control');
    assert.equal(await page.locator('#chat-submit').getAttribute('aria-expanded'), 'true');
    assert.equal(await page.locator('#chat-stop').isVisible(), true);
    assert.equal(fixture.clientMessages.some(message => message.type === 'queue_session_prompt'), false);
    const menuColors = await page.locator('#chat-send-options').evaluate(menu => {
      const probe = document.createElement('span');
      probe.style.backgroundColor = 'var(--panel)';
      document.body.append(probe);
      const expected = getComputedStyle(probe).backgroundColor;
      probe.remove();
      return { actual: getComputedStyle(menu).backgroundColor, expected };
    });
    assert.equal(menuColors.actual, menuColors.expected, 'menu follows the active theme surface color');
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('#chat-send-options').isVisible(), false);
    await openFollowUpMenu(page);
    await page.locator('[data-chat-send-option="queue"]').click();
    await page.waitForFunction(() => Object.values(state.chatQueuedPrompts || {})
      .some(entry => entry.status === 'sending'));

    const queuedCommand = fixture.clientMessages.find(message => message.type === 'queue_session_prompt');
    assert.ok(queuedCommand, 'running chat sends the queue command');
    assert.equal(queuedCommand.request.prompt, 'follow up while running');
    assert.equal(queuedCommand.request.thinking, false);
    assert.equal(queuedCommand.request.sessionId, fixture.session.id);
    assert.equal(fixture.clientMessages.some(message => message.type === 'start_session'), false);
    assert.equal(await page.locator('#chat-prompt').inputValue(), 'follow up while running');
    assert.equal(await page.locator('#chat-stop').isVisible(), true);
    assert.equal(await page.locator('#chat-submit').getAttribute('aria-label'), 'Waiting for queue confirmation');

    fixture.send({
      type: 'prompt_queue_status',
      sessionId: fixture.session.id,
      requestId: queuedCommand.request.requestId,
      prompt: 'follow up while running',
      status: 'queued',
    });
    await page.waitForFunction(() => document.querySelector('#chat-prompt').value === '');
    assert.match(await page.locator('#chat-queue-status').innerText(), /Queued for next turn/);
    fixture.send({
      type: 'prompt_queue_status',
      sessionId: fixture.session.id,
      requestId: queuedCommand.request.requestId,
      prompt: 'follow up while running',
      status: 'delivered',
    });
    await page.waitForFunction(() => document.querySelector('#chat-queue-status')?.hidden === true);

    await page.locator('#chat-prompt').fill('keep this if delivery is uncertain');
    await openFollowUpMenu(page);
    await page.locator('[data-chat-send-option="queue"]').click();
    await page.waitForFunction(() => Object.values(state.chatQueuedPrompts || {})
      .some(entry => entry.status === 'sending' && entry.prompt === 'keep this if delivery is uncertain'));
    const uncertainCommand = fixture.clientMessages.filter(message => message.type === 'queue_session_prompt').at(-1);
    fixture.send({
      type: 'prompt_queue_status', sessionId: fixture.session.id,
      requestId: uncertainCommand.request.requestId,
      prompt: 'keep this if delivery is uncertain', status: 'uncertain',
    });
    await page.waitForFunction(() => Object.values(state.chatQueuedPrompts || {})
      .some(entry => entry.status === 'uncertain' && entry.prompt === 'keep this if delivery is uncertain'));
    assert.equal(await page.locator('#chat-prompt').inputValue(), 'keep this if delivery is uncertain');
    assert.equal(await page.locator('#chat-submit').isDisabled(), true);
    await page.locator('#chat-submit').click({ force: true });
    assert.equal(fixture.clientMessages.filter(message => message.type === 'queue_session_prompt').length, 2);

    fixture.send({
      type: 'prompt_queue_status', sessionId: fixture.session.id,
      requestId: uncertainCommand.request.requestId,
      prompt: 'keep this if delivery is uncertain', status: 'failed', error: 'provider queue unavailable',
    });
    await page.waitForFunction(() => document.querySelector('#chat-submit')?.disabled === false);
    assert.equal(await page.locator('#chat-prompt').inputValue(), 'keep this if delivery is uncertain');
    assert.match(await page.locator('#chat-queue-status').innerText(), /Could not deliver/);
    assert.deepEqual(fixture.errors, []);
  } finally {
    await fixture.close();
    await browser.close();
  }
});

test('switching chats removes the previous session queue status on desktop and mobile layouts', {
  skip: !process.env.PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}),
  });
  try {
    for (const width of [390, 1280]) {
      const fixture = await openChatScrollPage(browser, { width });
      const { page } = fixture;
      try {
        fixture.addSession(`next-session-${width}`);
        await page.evaluate(() => {
          const requestId = 'stale-session-queue';
          state.chatQueuedPrompts = {
            [requestId]: {
              requestId,
              sessionId: state.chatSessionId,
              prompt: 'previous chat follow up',
              status: 'queued',
              action: 'queue',
            },
          };
          renderChatQueueStatus();
        });
        assert.match(await page.locator('#chat-queue-status').innerText(), /previous chat follow up/);

        await page.evaluate(async widthValue => {
          await pickChatSession(`next-session-${widthValue}`, '/synthetic/project');
        }, width);
        await page.waitForFunction(sessionId => state.chatSessionId === sessionId, `next-session-${width}`);
        await page.waitForFunction(() => document.querySelector('#chat-queue-status')?.hidden === true);
        assert.deepEqual(fixture.errors, []);
      } finally {
        await fixture.close();
      }
    }
  } finally {
    await browser.close();
  }
});

test('Codex steering confirms before clearing drafts and blocks uncertain retries', {
  skip: !process.env.PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}),
  });
  const fixture = await openChatScrollPage(browser, { provider: 'codex' });
  const { page, session } = fixture;
  try {
    await fixture.stopPolling();
    await fixture.startStream();
    assert.equal(await page.locator('#chat-steer').count(), 0);

    await page.locator('#chat-prompt').fill('steer the current turn');
    await openFollowUpMenu(page);
    assert.equal(await page.locator('[data-chat-send-option="steer"]').isVisible(), true);
    await page.locator('[data-chat-send-option="steer"]').click();
    await page.waitForFunction(() => Object.values(state.chatQueuedPrompts || {})
      .some(entry => entry.action === 'steer' && entry.status === 'sending'));
    const firstCommand = fixture.clientMessages.find(message => message.type === 'steer_session_prompt');
    assert.ok(firstCommand, 'Codex steering uses the dedicated steer command');
    assert.equal(firstCommand.request.sessionId, session.id);
    assert.equal(firstCommand.request.prompt, 'steer the current turn');
    assert.equal(await page.locator('#chat-prompt').inputValue(), 'steer the current turn');

    fixture.send({
      type: 'prompt_queue_status', action: 'steer', sessionId: session.id,
      requestId: firstCommand.request.requestId, prompt: firstCommand.request.prompt, status: 'steering',
    });
    await page.waitForFunction(() => /Steering current response/.test(document.querySelector('#chat-queue-status')?.innerText || ''));
    assert.equal(await page.locator('#chat-prompt').inputValue(), 'steer the current turn');
    fixture.send({
      type: 'prompt_queue_status', action: 'steer', sessionId: session.id,
      requestId: firstCommand.request.requestId, prompt: firstCommand.request.prompt, status: 'steered',
    });
    await page.waitForFunction(() => document.querySelector('#chat-prompt')?.value === '');
    await page.waitForFunction(() => document.querySelector('#chat-queue-status')?.hidden === true);

    await page.locator('#chat-prompt').fill('preserve an unconfirmed steer');
    await openFollowUpMenu(page);
    await page.locator('[data-chat-send-option="steer"]').click();
    await page.waitForFunction(() => Object.values(state.chatQueuedPrompts || {})
      .some(entry => entry.action === 'steer' && entry.status === 'sending' && entry.prompt === 'preserve an unconfirmed steer'));
    const uncertainCommand = fixture.clientMessages.filter(message => message.type === 'steer_session_prompt').at(-1);
    fixture.send({
      type: 'prompt_queue_status', action: 'steer', sessionId: session.id,
      requestId: uncertainCommand.request.requestId, prompt: uncertainCommand.request.prompt, status: 'uncertain',
    });
    await page.waitForFunction(() => Object.values(state.chatQueuedPrompts || {})
      .some(entry => entry.action === 'steer' && entry.status === 'uncertain'));
    assert.equal(await page.locator('#chat-prompt').inputValue(), 'preserve an unconfirmed steer');
    assert.equal(await page.locator('#chat-submit').isDisabled(), true);
    await page.locator('#chat-submit').click({ force: true });
    assert.equal(fixture.clientMessages.filter(message => message.type === 'steer_session_prompt').length, 2);
    assert.deepEqual(fixture.errors, []);
  } finally {
    await fixture.close();
    await browser.close();
  }
});

test('Claude exposes Send now in the follow-up menu and waits for server confirmation', {
  skip: !process.env.PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}),
  });
  const fixture = await openChatScrollPage(browser, { provider: 'claude' });
  const { page, session } = fixture;
  try {
    await fixture.stopPolling();
    await fixture.startStream();
    assert.equal(await page.locator('#chat-steer').count(), 0);

    await page.locator('#chat-prompt').fill('redirect Claude now');
    await openFollowUpMenu(page);
    assert.equal(await page.locator('[data-chat-send-option="steer"]').isVisible(), true);
    await page.locator('[data-chat-send-option="steer"]').click();
    const command = fixture.clientMessages.find(message => message.type === 'steer_session_prompt');
    assert.ok(command);
    assert.equal(command.request.sessionId, session.id);
    assert.equal(command.request.prompt, 'redirect Claude now');
    assert.equal(await page.locator('#chat-prompt').inputValue(), 'redirect Claude now');

    fixture.send({
      type: 'prompt_queue_status', action: 'steer', sessionId: session.id,
      requestId: command.request.requestId, prompt: command.request.prompt, status: 'steered',
    });
    await page.waitForFunction(() => document.querySelector('#chat-prompt')?.value === '');
    await page.waitForFunction(() => document.querySelector('#chat-queue-status')?.hidden === true);
    assert.deepEqual(fixture.errors, []);
  } finally {
    await fixture.close();
    await browser.close();
  }
});

test('unsupported providers only offer queueing from the single send control', {
  skip: !process.env.PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}),
  });
  const fixture = await openChatScrollPage(browser, { width: 390, provider: 'gemini' });
  const { page } = fixture;
  try {
    await fixture.stopPolling();
    await fixture.startStream();
    await page.locator('#chat-prompt').fill('queue while Gemini is running');
    await openFollowUpMenu(page);
    const menuLayout = await page.locator('#chat-send-options').evaluate(menu => ({
      columns: getComputedStyle(document.querySelector('.composer-input-row')).gridTemplateColumns.split(' ').length,
      left: menu.getBoundingClientRect().left,
      right: menu.getBoundingClientRect().right,
      viewportWidth: window.innerWidth,
    }));
    assert.equal(menuLayout.columns, 4, 'narrow running composer keeps Send and Stop on one row');
    assert.ok(menuLayout.left >= 0 && menuLayout.right <= menuLayout.viewportWidth, 'menu stays within the viewport');
    assert.equal(await page.locator('[data-chat-send-option="queue"]').isVisible(), true);
    assert.equal(await page.locator('[data-chat-send-option="steer"]').isVisible(), false);
    await page.locator('[data-chat-send-option="queue"]').click();
    await page.waitForFunction(() => Object.values(state.chatQueuedPrompts || {})
      .some(entry => entry.action === 'queue' && entry.status === 'sending'));
    assert.equal(fixture.clientMessages.filter(message => message.type === 'queue_session_prompt').length, 1);
    assert.equal(fixture.clientMessages.some(message => message.type === 'steer_session_prompt'), false);
    assert.deepEqual(fixture.errors, []);
  } finally {
    await fixture.close();
    await browser.close();
  }
});
