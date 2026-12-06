const assert = require('node:assert/strict');
const { test } = require('node:test');
const { openChatScrollPage } = require('./fixtures/chat-scroll-page.cjs');

test('approval cards escape content, require full review, and never reopen from stale events', {
  skip: !process.env.PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}),
  });
  const fixture = await openChatScrollPage(browser, { provider: 'codex' });
  const { page, session, clientMessages } = fixture;
  const request = {
    interactionId: 'approval-1', sessionId: session.id, provider: 'codex',
    kind: 'command_approval', title: '<script>window.__approvalXss = true</script>',
    command: 'printf "safe fixture"', cwd: '/synthetic/project',
    actions: ['allow', 'deny'], revision: 1, createdAt: '2026-12-03T00:00:00Z',
  };
  try {
    await fixture.stopPolling();
    fixture.send({ type: 'interaction_required', interaction: request });
    const card = page.locator('.interaction-card[data-interaction-id="approval-1"]');
    await card.waitFor();
    assert.equal(await page.locator('#chat-interactions script').count(), 0);
    assert.match(await card.innerText(), /<script>window\.__approvalXss = true<\/script>/);
    assert.equal(await page.evaluate(() => window.__approvalXss), undefined);
    assert.equal(await card.getByRole('button', { name: 'Allow once' }).isDisabled(), true);
    assert.equal(await card.getByRole('button', { name: 'Deny' }).isDisabled(), false);

    await card.getByRole('button', { name: 'Inspect full request details' }).click();
    assert.equal(await card.locator('details[open] pre').textContent(), request.command);
    assert.equal(await card.getByRole('button', { name: 'Allow once' }).isDisabled(), false);
    await card.getByRole('button', { name: 'Allow once' }).click();
    await page.waitForFunction(() => state.chatInteractionsById['approval-1']?.status === 'answering');
    const resolve = clientMessages.find(message => message.type === 'resolve_interaction');
    assert.equal(resolve.request.action, 'allow');
    assert.equal(resolve.request.sessionId, session.id);

    fixture.send({
      type: 'interaction_updated', interactionId: 'approval-1', sessionId: session.id,
      status: 'approved', action: 'allow', revision: 3,
    });
    await page.waitForFunction(() => state.chatInteractionsById['approval-1']?.status === 'approved');
    fixture.send({ type: 'interaction_required', interaction: request });
    await page.waitForTimeout(100);
    assert.equal(await page.evaluate(() => state.chatInteractionsById['approval-1'].status), 'approved');
    assert.equal(await card.getByRole('button', { name: 'Allow once' }).isDisabled(), true);
    assert.deepEqual(fixture.errors, []);
  } finally {
    await fixture.close();
    await browser.close();
  }
});

test('typed question drafts survive rejection and all pending cards remain visible', {
  skip: !process.env.PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}),
  });
  const fixture = await openChatScrollPage(browser, { provider: 'codex' });
  const { page, session, clientMessages } = fixture;
  try {
    await fixture.stopPolling();
    const question = {
      interactionId: 'question-1', sessionId: session.id, provider: 'codex',
      kind: 'user_input', title: 'Codex needs an answer',
      questions: [{ id: 'goal', header: 'Goal', question: 'What should the fixture do?', options: [] }],
      actions: ['answer', 'cancel'], revision: 1, createdAt: '2026-12-03T00:00:01Z',
    };
    fixture.send({ type: 'interaction_required', interaction: question });
    const card = page.locator('.interaction-card[data-interaction-id="question-1"]');
    await card.waitFor();
    await card.getByLabel('What should the fixture do?').fill('keep this answer');
    await card.getByRole('button', { name: 'Submit answer' }).click();
    await page.waitForFunction(() => state.chatInteractionsById['question-1']?.status === 'answering');
    assert.equal(await page.locator('#chat-interactions .interaction-card').count(), 0);
    assert.equal(await page.locator('#chat-interactions').isHidden(), true);
    assert.equal(await page.locator('#chat-output').evaluate(element => element.classList.contains('has-pending-interactions')), false);
    const resolve = clientMessages.find(message => message.type === 'resolve_interaction');
    assert.deepEqual(resolve.request.answers, { goal: 'keep this answer' });

    fixture.send({
      type: 'interaction_decision_rejected', interactionId: 'question-1', sessionId: session.id,
      message: 'The answer does not match the question schema.',
    });
    await page.waitForFunction(() => state.chatInteractionsById['question-1']?.status === 'pending');
    assert.equal(await card.getByLabel('What should the fixture do?').inputValue(), 'keep this answer');
    assert.deepEqual(await page.evaluate(() => state.chatInteractionDraftsById['question-1']), { goal: 'keep this answer' });

    for (let index = 0; index < 10; index += 1) {
      fixture.send({ type: 'interaction_required', interaction: {
        interactionId: `pending-${index}`, sessionId: session.id, provider: 'codex',
        kind: 'permission_approval', title: `Pending request ${index}`,
        detail: 'Requested permission profile: {"fileSystem":{"read":["/tmp"]}}',
        actions: ['allow', 'deny'], revision: 1,
        createdAt: `2026-12-03T00:00:${String(index + 2).padStart(2, '0')}Z`,
      } });
    }
    await page.waitForFunction(() => document.querySelectorAll('#chat-interactions .interaction-card').length === 11);
    assert.deepEqual(fixture.errors, []);
  } finally {
    await fixture.close();
    await browser.close();
  }
});

test('Claude multi-select questions submit selected options and close after answer confirmation', {
  skip: !process.env.PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}),
  });
  const fixture = await openChatScrollPage(browser, { width: 390, provider: 'claude' });
  const { page, session, clientMessages } = fixture;
  try {
    await fixture.stopPolling();
    fixture.send({ type: 'interaction_required', interaction: {
      interactionId: 'claude-question-multi', sessionId: session.id, provider: 'claude',
      kind: 'user_input', title: 'Claude Code asks you a question',
      questions: [{
        id: 'claude_question_0', header: 'Scope', question: 'Which fixtures should run?',
        multiSelect: true, allowOther: true,
        options: [
          { value: 'Unit', label: 'Unit', description: 'Fast tests' },
          { value: 'Integration', label: 'Integration', description: 'Service tests' },
        ],
      }],
      actions: ['answer', 'cancel'], revision: 1, createdAt: '2026-12-03T00:00:02Z',
    } });
    const card = page.locator('.interaction-card[data-interaction-id="claude-question-multi"]');
    await card.waitFor();
    await card.getByRole('group', { name: 'Scope · Which fixtures should run? · choose one or more', exact: true }).waitFor();
    await card.getByRole('checkbox', { name: 'Unit — Fast tests', exact: true }).check();
    await card.getByRole('checkbox', { name: 'Other', exact: true }).check();
    await card.getByLabel('Other answer for Scope').fill('Fixture-specific');
    await card.getByRole('button', { name: 'Submit answer' }).click();
    await page.waitForFunction(() => state.chatInteractionsById['claude-question-multi']?.status === 'answering');
    const resolve = clientMessages.find(message => message.type === 'resolve_interaction');
    assert.deepEqual(resolve.request.answers, {
      claude_question_0: { options: ['Unit'], other: 'Fixture-specific', otherSelected: true },
    });
    fixture.send({
      type: 'interaction_updated', interactionId: 'claude-question-multi', sessionId: session.id,
      status: 'answered', action: 'answer', revision: 2,
    });
    await page.waitForFunction(() => state.chatInteractionsById['claude-question-multi']?.status === 'answered');
    assert.equal(await page.locator('#chat-interactions .interaction-card').count(), 0);
    assert.equal(await page.locator('#chat-interactions').isHidden(), true);
    assert.equal(await page.locator('#chat-output').evaluate(element => element.classList.contains('has-pending-interactions')), false);
    assert.deepEqual(fixture.errors, []);
  } finally {
    await fixture.close();
    await browser.close();
  }
});

test('incomplete provider details disable allow and structured answers', {
  skip: !process.env.PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}),
  });
  const fixture = await openChatScrollPage(browser, { provider: 'codex' });
  const { page, session, clientMessages } = fixture;
  try {
    await fixture.stopPolling();
    fixture.send({ type: 'interaction_required', interaction: {
      interactionId: 'incomplete-approval', sessionId: session.id, provider: 'codex',
      kind: 'command_approval', title: 'Review is incomplete', command: 'truncated command…',
      reviewIncomplete: true, actions: ['allow', 'deny'], revision: 1,
      createdAt: '2026-12-03T00:00:02Z',
    } });
    const approval = page.locator('.interaction-card[data-interaction-id="incomplete-approval"]');
    await approval.waitFor();
    assert.equal(await approval.getByRole('button', { name: 'Allow once' }).isDisabled(), true);
    assert.equal(await approval.getByRole('button', { name: 'Deny' }).isDisabled(), false);
    assert.match(await approval.innerText(), /Allow is disabled/);

    fixture.send({ type: 'interaction_required', interaction: {
      interactionId: 'incomplete-question', sessionId: session.id, provider: 'codex',
      kind: 'user_input', title: 'Question details are incomplete', reviewIncomplete: true,
      questions: [{ id: 'goal', header: 'Goal', question: 'Partially visible question', options: [] }],
      actions: ['answer', 'cancel'], revision: 1,
      createdAt: '2026-12-03T00:00:03Z',
    } });
    const question = page.locator('.interaction-card[data-interaction-id="incomplete-question"]');
    await question.waitFor();
    assert.equal(await question.getByRole('button', { name: 'Submit answer' }).isDisabled(), true);
    assert.match(await question.innerText(), /Answering is disabled/);
    assert.equal(clientMessages.filter(message => message.type === 'resolve_interaction').length, 0);
    assert.deepEqual(fixture.errors, []);
  } finally {
    await fixture.close();
    await browser.close();
  }
});

test('narrow approval cards remain usable with keyboard-only denial', {
  skip: !process.env.PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}),
  });
  const fixture = await openChatScrollPage(browser, { width: 360, provider: 'codex' });
  const { page, session, clientMessages } = fixture;
  try {
    await fixture.stopPolling();
    fixture.send({ type: 'interaction_required', interaction: {
      interactionId: 'approval-keyboard', sessionId: session.id, provider: 'codex',
      kind: 'command_approval', title: 'Review a long command',
      command: `printf '${'long-safe-argument-'.repeat(120)}'`, cwd: '/synthetic/project',
      actions: ['allow', 'deny'], revision: 1, createdAt: '2026-12-03T00:00:04Z',
    } });
    const card = page.locator('.interaction-card[data-interaction-id="approval-keyboard"]');
    await card.waitFor();
    const geometry = await card.evaluate(element => ({
      cardWidth: element.getBoundingClientRect().width,
      viewportWidth: window.innerWidth,
      panelWidth: element.parentElement.clientWidth,
      panelScrollWidth: element.parentElement.scrollWidth,
    }));
    assert.ok(geometry.cardWidth <= geometry.viewportWidth);
    assert.ok(geometry.panelScrollWidth <= geometry.panelWidth + 1);

    const deny = card.getByRole('button', { name: 'Deny' });
    await deny.focus();
    assert.equal(await deny.evaluate(element => document.activeElement === element), true);
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => state.chatInteractionsById['approval-keyboard']?.status === 'answering');
    const decision = clientMessages.find(message => message.type === 'resolve_interaction');
    assert.equal(decision.request.action, 'deny');
    assert.deepEqual(fixture.errors, []);
  } finally {
    await fixture.close();
    await browser.close();
  }
});
