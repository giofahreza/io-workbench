const assert = require('node:assert/strict');
const { test } = require('node:test');
const { openChatScrollPage } = require('./fixtures/chat-scroll-page.cjs');

test('adding an already registered hidden project restores it to the sidebar', { skip: !process.env.PLAYWRIGHT_MODULE }, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({ headless: true, ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}) });
  const fixture = await openChatScrollPage(browser);
  const { page } = fixture;
  const hiddenProject = { name: 'Hidden project', path: '/synthetic/hidden-project', sessions: [] };
  try {
    await page.route('**/api/projects/create', (route) => route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify(hiddenProject),
    }));
    await page.route('**/api/projects?includeSessions=true', (route) => route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ projects: [fixture.session.projectPath, hiddenProject.path].map((path) => ({
        name: path === hiddenProject.path ? hiddenProject.name : 'Synthetic project',
        path,
        sessions: [],
      })) }),
    }));
    await page.evaluate(({ project }) => {
      state.projects.push(project);
      state.projectMeta[project.path] = { hidden: true, label: 'My project label' };
      renderProjects();
    }, { project: hiddenProject });
    assert.equal(await page.locator(`[data-sidebar-project="${hiddenProject.path}"]`).count(), 0);

    await page.evaluate((path) => addProjectPath(path), hiddenProject.path);

    const restored = page.locator(`[data-sidebar-project="${hiddenProject.path}"]`);
    assert.equal(await restored.count(), 1);
    assert.equal(await restored.innerText(), 'My project label\n/synthetic/hidden-project\n0 sessions');
    assert.equal(await page.evaluate(() => localStorage.getItem('iowb.activeProjectPath')), hiddenProject.path);
    assert.deepEqual(await page.evaluate((path) => state.projectMeta[path], hiddenProject.path), { label: 'My project label' });
    assert.deepEqual(fixture.errors, []);
  } finally {
    await fixture.close();
    await browser.close();
  }
});

test('a failed add leaves a hidden project hidden', { skip: !process.env.PLAYWRIGHT_MODULE }, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({ headless: true, ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}) });
  const fixture = await openChatScrollPage(browser);
  const { page } = fixture;
  const hiddenProject = { name: 'Hidden project', path: '/synthetic/hidden-project', sessions: [] };
  try {
    await page.route('**/api/projects/create', (route) => route.fulfill({
      status: 500,
      contentType: 'application/json',
      body: JSON.stringify({ error: 'Project registration failed' }),
    }));
    await page.evaluate(({ project }) => {
      state.projects.push(project);
      state.projectMeta[project.path] = { hidden: true, label: 'My project label' };
      renderProjects();
    }, { project: hiddenProject });

    await assert.rejects(page.evaluate((path) => addProjectPath(path), hiddenProject.path), /Project registration failed/);

    assert.equal(await page.locator(`[data-sidebar-project="${hiddenProject.path}"]`).count(), 0);
    assert.deepEqual(await page.evaluate((path) => state.projectMeta[path], hiddenProject.path), { hidden: true, label: 'My project label' });
    assert.deepEqual(fixture.errors, []);
  } finally {
    await fixture.close();
    await browser.close();
  }
});
