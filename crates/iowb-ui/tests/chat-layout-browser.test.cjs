const assert = require('node:assert/strict');
const { test } = require('node:test');
const { openChatScrollPage } = require('./fixtures/chat-scroll-page.cjs');

test('chat controls, text and assistant footer stay readable at narrow and desktop widths', {
  skip: !process.env.PLAYWRIGHT_MODULE,
  timeout: 60000,
}, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({
    headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}),
  });
  try {
    for (const width of [320, 390, 700, 768, 1280]) {
      const fixture = await openChatScrollPage(browser, { width });
      try {
        await fixture.page.locator('#prompt-config-toggle').click();
        const promptControls = await fixture.page.evaluate(() => {
          const actions = document.querySelector('.prompt-config-actions');
          const route = document.querySelector('.chat-route-row');
          const fast = document.querySelector('.chat-fast-control-row');
          const center = element => {
            const rect = element.getBoundingClientRect();
            return (rect.top + rect.bottom) / 2;
          };
          return {
            routeParent: route.parentElement.className,
            fastParent: fast.parentElement.className,
            routeCenter: center(route),
            fastCenter: center(fast),
            routeLabel: document.querySelector('#chat-route').getAttribute('aria-label'),
            routeText: route.innerText,
            fastLabel: fast.querySelector('.chat-fast-copy strong').textContent,
            removedControls: ['#chat-route-status', '#chat-fast-status', '.chat-fast-hint', '#chat-thinking-toggle', '#chat-session-config']
              .map(selector => document.querySelector(selector) === null),
            displaySettings: [...document.querySelectorAll('[data-chat-display-setting]')]
              .map(input => input.closest('.prompt-config-actions') !== null),
            actionsWrap: getComputedStyle(actions).flexWrap,
            documentWidth: document.documentElement.scrollWidth,
            viewportWidth: document.documentElement.clientWidth,
            panelWidth: document.querySelector('#prompt-config-panel').getBoundingClientRect().width,
            composerContentWidth: (() => {
              const composer = document.querySelector('.chat-composer');
              const style = getComputedStyle(composer);
              return composer.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
            })(),
          };
        });
        assert.equal(promptControls.routeParent, 'prompt-config-actions');
        assert.equal(promptControls.fastParent, 'prompt-config-actions');
        assert.equal(promptControls.routeLabel, 'Chat route');
        assert.doesNotMatch(promptControls.routeText, /Chat route/);
        assert.equal(promptControls.fastLabel, 'Fast');
        assert.deepEqual(promptControls.removedControls, [true, true, true, true, true]);
        assert.deepEqual(promptControls.displaySettings, [true, true, true]);
        assert.equal(promptControls.actionsWrap, 'nowrap');
        assert.ok(Math.abs(promptControls.routeCenter - promptControls.fastCenter) < 1, JSON.stringify(promptControls));
        assert.ok(promptControls.documentWidth <= promptControls.viewportWidth, JSON.stringify(promptControls));
        assert.ok(Math.abs(promptControls.panelWidth - promptControls.composerContentWidth) < 1, JSON.stringify(promptControls));
        const idleControls = await fixture.page.evaluate(() => {
          const row = document.querySelector('.composer-input-row');
          const composer = document.querySelector('.chat-composer');
          const style = getComputedStyle(composer);
          const rect = element => {
            const box = element.getBoundingClientRect();
            return { width: box.width, height: box.height };
          };
          return {
            running: row.classList.contains('is-running'),
            rowWidth: row.getBoundingClientRect().width,
            composerContentWidth: composer.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight),
            promptConfig: rect(document.querySelector('#prompt-config-toggle')),
            submit: rect(document.querySelector('#chat-submit')),
          };
        });
        assert.equal(idleControls.running, false);
        assert.ok(Math.abs(idleControls.rowWidth - idleControls.composerContentWidth) < 1, JSON.stringify(idleControls));
        assert.ok(Math.abs(idleControls.promptConfig.width - idleControls.submit.width) < 0.1, JSON.stringify(idleControls));
        assert.ok(Math.abs(idleControls.promptConfig.height - idleControls.submit.height) < 0.1, JSON.stringify(idleControls));
        await fixture.page.evaluate(() => {
          state.preferences.chatCli = 'codex';
          state.preferences.chatProvider = 'codex';
          state.preferences.chatFast = false;
          updateChatFastControl();
        });
        assert.equal(await fixture.page.locator('#chat-fast-toggle').isEnabled(), true);
        assert.equal(await fixture.page.locator('#chat-fast-toggle').getAttribute('aria-label'), 'Turn on Fast');
        await fixture.page.locator('.chat-fast-control').click();
        assert.equal(await fixture.page.locator('#chat-fast-toggle').isChecked(), true);
        assert.ok(await fixture.page.locator('.chat-fast-control').evaluate(element => element.classList.contains('active')));
        assert.equal(await fixture.page.locator('#chat-fast-toggle').getAttribute('aria-label'), 'Turn off Fast');
        await fixture.page.evaluate(() => {
          state.chatProcessing = true;
          updateChatComposerState();
        });
        const runningControls = await fixture.page.evaluate(() => {
          const row = document.querySelector('.composer-input-row');
          const rect = element => {
            const box = element.getBoundingClientRect();
            return { width: box.width, height: box.height };
          };
          const composer = document.querySelector('.chat-composer');
          const style = getComputedStyle(composer);
          return {
            running: row.classList.contains('is-running'),
            rowWidth: rect(row).width,
            composerContentWidth: composer.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight),
            promptConfig: rect(document.querySelector('#prompt-config-toggle')),
            submit: rect(document.querySelector('#chat-submit')),
            stop: rect(document.querySelector('#chat-stop')),
          };
        });
        assert.equal(runningControls.running, true);
        assert.ok(Math.abs(runningControls.rowWidth - runningControls.composerContentWidth) < 1, JSON.stringify(runningControls));
        assert.ok(Math.abs(runningControls.promptConfig.width - runningControls.stop.width) < 0.1, JSON.stringify(runningControls));
        assert.ok(Math.abs(runningControls.promptConfig.height - runningControls.stop.height) < 0.1, JSON.stringify(runningControls));
        assert.ok(Math.abs(runningControls.promptConfig.width - runningControls.submit.width) < 0.1, JSON.stringify(runningControls));
        assert.ok(Math.abs(runningControls.promptConfig.height - runningControls.submit.height) < 0.1, JSON.stringify(runningControls));
        assert.ok(Math.abs(runningControls.submit.width - runningControls.stop.width) < 0.1, JSON.stringify(runningControls));
        assert.ok(Math.abs(runningControls.submit.height - runningControls.stop.height) < 0.1, JSON.stringify(runningControls));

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
