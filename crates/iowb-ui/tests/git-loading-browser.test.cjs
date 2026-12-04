const assert = require('node:assert/strict');
const { test } = require('node:test');
const { openChatScrollPage } = require('./fixtures/chat-scroll-page.cjs');

test('Git loading handles empty workspaces, slow requests and out-of-order results', { skip: !process.env.PLAYWRIGHT_MODULE }, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({ headless: true, ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}) });
  const fixture = await openChatScrollPage(browser);
  const { page } = fixture;
  try {
    await fixture.stopPolling();
    let mode = 'empty';
    let postCount = 0;
    let branchesReturned = false;
    await page.route('**/api/git/**', async (route) => {
      const request = route.request();
      const url = new URL(request.url());
      const path = url.pathname;
      if (request.method() !== 'GET') postCount += 1;
      let body = {};
      if (path === '/api/git/workspace') body = mode === 'empty' ? { repositories: [] } : {
        defaultRepositoryId: 'root', hasRootRepository: true,
        repositories: [{ id: 'root', name: 'Root', path: '/synthetic/project', relativePath: '.', kind: 'root', initialized: true }],
      };
      if (path === '/api/git/workspace' && mode === 'race') {
        const project = url.searchParams.get('project');
        if (project === 'A') await new Promise((resolve) => setTimeout(resolve, 900));
        body = { defaultRepositoryId: 'root', hasRootRepository: true, repositories: [{ id: 'root', name: project, relativePath: '.', initialized: true }] };
      }
      if (path === '/api/git/status') body = { branch: 'main', files: [] };
      if (path === '/api/git/branches') {
        await new Promise((resolve) => setTimeout(resolve, 1200));
        branchesReturned = true;
        body = { localBranches: ['main'], remoteBranches: [] };
      }
      if (path === '/api/git/commits') {
        await new Promise((resolve) => setTimeout(resolve, 700));
        body = { commits: [{ message: 'Old commit', hash: 'abc', author: 'A', email: 'a', date: 'today' }] };
      }
      if (path === '/api/git/diff') {
        await new Promise((resolve) => setTimeout(resolve, 700));
        body = { diff: 'old diff content' };
      }
      if (path === '/api/git/tags' && mode === 'failure') {
        return route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ error: 'Git tags unavailable' }) });
      }
      if (path === '/api/git/tags') body = { tags: [{ name: 'Current tag', hash: 'abc', objectType: 'commit', date: 'today' }] };
      try { await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) }); } catch {}
    });
    await page.evaluate(() => switchView('git'));
    assert.equal(await page.locator('.git-no-repository').isVisible(), true);
    assert.equal(await page.locator('.git-view-tabs').isVisible(), false);
    page.once('dialog', (dialog) => dialog.dismiss());
    await page.locator('#git-empty-init').click();
    assert.equal(postCount, 0);
    mode = 'repo';
    await page.locator('#git-empty-refresh').click();
    await page.waitForFunction(() => document.querySelector('#git-files').innerText.includes('Working tree is clean.'));
    assert.equal(branchesReturned, false, 'status should not wait for branches');
    assert.equal(await page.locator('.git-no-repository').isVisible(), false);
    assert.equal(await page.locator('.git-view-tabs').isVisible(), true);
    await page.evaluate(() => { setGitActiveView('history'); setGitActiveView('tags'); });
    await page.waitForFunction(() => document.querySelector('#git-output').innerText.includes('Current tag'));
    await page.waitForTimeout(1000);
    assert.match(await page.locator('#git-output').innerText(), /Current tag/);
    assert.doesNotMatch(await page.locator('#git-output').innerText(), /Old commit/);
    await page.evaluate(() => { setGitActiveView('changes'); gitDiffForFile('old.txt', false); setGitActiveView('tags'); });
    await page.waitForTimeout(1000);
    assert.match(await page.locator('#git-output').innerText(), /Current tag/);
    assert.doesNotMatch(await page.locator('#git-output').innerText(), /old diff content/);
    mode = 'failure';
    await page.evaluate(() => setGitActiveView('tags'));
    await page.waitForFunction(() => document.querySelector('#git-output').innerText.includes('Select this tab to retry.'));
    assert.match(await page.locator('#git-output').innerText(), /Git tags unavailable/);
    mode = 'race';
    const projectRace = await page.evaluate(async () => {
      window.testProject = 'A';
      activeProjectKey = () => window.testProject;
      state.gitWorkspace = null;
      const first = loadGitStatus();
      window.testProject = 'B';
      const second = loadGitStatus();
      await Promise.all([first, second]);
      return { active: activeProjectKey(), workspace: state.gitWorkspaceProject, repository: state.gitWorkspace.repositories[0].name };
    });
    assert.deepEqual(projectRace, { active: 'B', workspace: 'B', repository: 'B' });
    assert.deepEqual(fixture.errors, []);
  } finally {
    await fixture.close();
    await browser.close();
  }
});

test('empty Git state is usable on a narrow screen', { skip: !process.env.PLAYWRIGHT_MODULE }, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({ headless: true, ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}) });
  const fixture = await openChatScrollPage(browser, { width: 390 });
  try {
    let initialized = false;
    await fixture.page.route('**/api/git/workspace?*', (route) => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(initialized
      ? { defaultRepositoryId: 'root', hasRootRepository: true, repositories: [{ id: 'root', name: 'Root', path: '/synthetic/project', relativePath: '.', initialized: true }] }
      : { repositories: [] }) }));
    await fixture.page.route('**/api/git/init', (route) => {
      initialized = true;
      return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ success: true, output: 'Initialized' }) });
    });
    await fixture.page.evaluate(() => switchView('git'));
    assert.equal(await fixture.page.locator('.git-no-repository').isVisible(), true);
    assert.equal(await fixture.page.locator('#git-empty-init').isVisible(), true);
    assert.equal(await fixture.page.locator('#git-empty-refresh').isVisible(), true);
    assert.equal(await fixture.page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    fixture.page.once('dialog', (dialog) => dialog.accept());
    await fixture.page.locator('#git-empty-init').click();
    await fixture.page.waitForFunction(() => document.querySelector('#git-view').dataset.gitEmpty === 'false');
    assert.equal(initialized, true);
  } finally {
    await fixture.close();
    await browser.close();
  }
});
