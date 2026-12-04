const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { test } = require('node:test');

test('Git file groups stay compact and filenames remain left aligned', { skip: !process.env.PLAYWRIGHT_MODULE }, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({ headless: true, ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}) });
  try {
    for (const width of [390, 1280]) {
      const page = await browser.newPage({ viewport: { width, height: 800 } });
      await page.setContent('<div id="git-files" class="list git-file-list" style="height:600px;width:320px"><div class="git-commit-inline">Commit</div><div class="git-change-section"><article class="git-file-row"><input type="checkbox"><button class="git-file-main"><span class="git-file-icon"></span><strong>example.txt</strong></button><span class="git-row-actions"><span>+1 −2</span></span></article></div></div>');
      for (const file of ['styles/base.css', 'styles/workspace.css', 'styles/shell-and-git.css']) {
        await page.addStyleTag({ content: readFileSync(join(__dirname, '../static', file), 'utf8') });
      }
      const layout = await page.evaluate(() => {
        const bounds = (selector) => document.querySelector(selector).getBoundingClientRect();
        return { groupHeight: bounds('.git-change-section').height, rowHeight: bounds('.git-file-row').height, iconGap: bounds('.git-file-main strong').left - bounds('.git-file-icon').right };
      });
      assert.ok(layout.groupHeight < 100, JSON.stringify(layout));
      assert.ok(layout.rowHeight < 60, JSON.stringify(layout));
      assert.ok(layout.iconGap <= 10, JSON.stringify(layout));
      await page.close();
    }
  } finally {
    await browser.close();
  }
});

test('Git result lists stay compact across tabs and viewport sizes', { skip: !process.env.PLAYWRIGHT_MODULE }, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const { openChatScrollPage } = require('./fixtures/chat-scroll-page.cjs');
  const browser = await chromium.launch({ headless: true, ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}) });
  try {
    for (const width of [390, 1280]) {
      const fixture = await openChatScrollPage(browser, { width });
      const { page } = fixture;
      await page.evaluate(() => switchView('git'));
      await page.evaluate(() => { document.querySelector('#git-view').dataset.gitEmpty = 'false'; });
      for (const view of ['history', 'branches', 'stash', 'tags']) {
        for (const count of [0, 1, 2, 12]) {
          const layout = await page.evaluate(({ view, count }) => {
            setGitActiveView(view, { load: false });
            const items = Array.from({ length: count }, (_, index) => index);
            if (view === 'history') renderGitCommits('#git-output', { commits: items.map((index) => ({ message: `Commit ${index}`, hash: '0123456789abcdef', author: 'Author', email: 'a@example.com', date: '2026-01-01', stats: '1 file changed' })) });
            if (view === 'branches') renderGitBranches('#git-output', { localBranches: items.map((index) => `branch-${index}`), remoteBranches: count ? ['origin/main'] : [] });
            if (view === 'stash') renderGitStashes('#git-output', { stashes: items.map((index) => ({ message: `Stash ${index}`, reference: `stash@{${index}}`, hash: '0123456789', author: 'Author', date: '2026-01-01' })) });
            if (view === 'tags') renderGitTags('#git-output', { tags: items.map((index) => ({ name: `v1.0.${index}`, hash: '0123456789', objectType: 'commit', date: '2026-01-01' })) });
            const output = document.querySelector('#git-output');
            return { align: getComputedStyle(output).alignContent, heights: [...output.children].map((row) => row.getBoundingClientRect().height), scroll: output.scrollHeight, height: output.clientHeight };
          }, { view, count });
          assert.equal(layout.align, 'start', JSON.stringify({ width, view, count, layout }));
          if (count < 12) assert.ok(layout.heights.every((height) => height < 180), JSON.stringify({ width, view, count, layout }));
          if (count === 12 && view !== 'branches') assert.ok(layout.scroll > layout.height, JSON.stringify({ width, view, count, layout }));
        }
      }
      if (width === 1280) {
        assert.deepEqual(await page.locator('.main-tab-switcher button').evaluateAll((buttons) => buttons.map((button) => button.dataset.view)), ['shell', 'files', 'chat', 'git']);
        const chat = page.locator('.main-tab-switcher button[data-view="chat"]');
        assert.equal(await chat.getAttribute('aria-label'), 'Chat');
        assert.notEqual(await chat.evaluate((button) => getComputedStyle(button, '::before').maskImage), 'none');
        await chat.click();
        assert.equal(await page.locator('#chat-view').getAttribute('aria-hidden'), 'false');
        assert.ok(await chat.evaluate((button) => button.classList.contains('active')));
      }
      await fixture.context.close();
    }
  } finally {
    await browser.close();
  }
});
