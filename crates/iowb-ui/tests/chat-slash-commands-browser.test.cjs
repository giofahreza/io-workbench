const assert = require('node:assert/strict');
const { test } = require('node:test');
const { openChatScrollPage } = require('./fixtures/chat-scroll-page.cjs');
test('slash commands accept keyboard and touch input above the composer without sending a model turn', { skip: !process.env.PLAYWRIGHT_MODULE }, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({ headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}) });
  const newContext=browser.newContext.bind(browser);
  browser.newContext=options=>newContext({...options,hasTouch:options.viewport.width<500});
  try {
    for (const width of [1280,390]) {
      const fixture = await openChatScrollPage(browser,{width});
      const {page} = fixture;
      try {
        const commands=[{id:'app:help',name:'help',description:'Show supported commands',source:'workbench',available:true,verified:true},{id:'app:status',name:'status',description:'Show status',source:'workbench',available:true,verified:true}];
        let prepared=0,dialogs=0;
        await page.route('**/api/chat/commands?**',route=>route.fulfill({contentType:'application/json',body:JSON.stringify({commands,revision:'release-fixture'})}));
        await page.route('**/api/chat/commands/prepare',route=>{
          assert.equal(route.request().postDataJSON().prompt.trim(),'/help');
          prepared++;
          return route.fulfill({contentType:'application/json',body:JSON.stringify({action:'help'})});
        });
        page.on('dialog',async dialog=>{dialogs++;await dialog.accept();});
        const input=page.locator('#chat-prompt');
        await input.fill('/');
        const menu=page.locator('#chat-slash-commands');
        await menu.waitFor({state:'visible'});
        assert.equal(await menu.locator('[role=option]').count(),2);
        const bounds=await menu.boundingBox();
        assert.ok(bounds.x>=0 && bounds.x+bounds.width<=width+1);
        const multiline='/status\n/st\n/goal pause /path';
        const secondLineCaret='/status\n/st'.length;
        await input.fill(multiline);
        await input.evaluate((element,caret)=>{
          element.setSelectionRange(caret,caret);
          element.dispatchEvent(new Event('input',{bubbles:true}));
        },secondLineCaret);
        await menu.waitFor({state:'visible'});
        assert.deepEqual(await menu.locator('[role=option]').allTextContents().then(labels=>labels.map(label=>label.trim().split(/\s+/)[0])),['/status']);
        if(width===1280)await input.press('Tab');
        else await menu.locator('[role=option]').first().tap();
        assert.equal(await input.inputValue(),'/status\n/status \n/goal pause /path');
        await input.fill('/he');
        if(width===1280)await input.press('Tab');
        else await menu.locator('[role=option]').first().tap();
        assert.equal(await input.inputValue(),'/help ');
        await input.press('Enter');
        await page.waitForFunction(()=>document.querySelector('#chat-prompt').value==='');
        assert.equal(prepared,1);
        assert.equal(dialogs,1);
        assert.equal(fixture.clientMessages.filter(m=>m.type==='start_session').length,0);
        assert.deepEqual(fixture.errors,[]);
      }finally{await fixture.close();}
    }
  }finally{await browser.close();}
});

test('AC-008 slash command batches wait for a fake server start acknowledgment before preparing the next line', { skip: !process.env.PLAYWRIGHT_MODULE }, async () => {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE);
  const browser = await chromium.launch({ headless: true,
    ...(process.env.CHROME_EXECUTABLE ? { executablePath: process.env.CHROME_EXECUTABLE } : {}) });
  try {
    const fixture = await openChatScrollPage(browser, { width: 1280 });
    const { page } = fixture;
    try {
      const prompt = '/plugin:one arg / path';
      const commands = [
        { id: 'claude:plugin:one', name: 'plugin:one', description: 'Fixture prompt', source: 'claude', action: 'prompt', available: true, verified: true },
        { id: 'app:status', name: 'status', description: 'Show status', source: 'workbench', action: 'status', available: true, verified: true },
      ];
      const prepares = [];
      await page.route('**/api/chat/commands?**', route => route.fulfill({
        contentType: 'application/json',
        body: JSON.stringify({ commands, revision: 'batch-fixture' }),
      }));
      await page.route('**/api/chat/commands/prepare', route => {
        const command = route.request().postDataJSON().prompt.trim();
        prepares.push(command);
        return route.fulfill({
          contentType: 'application/json',
          body: JSON.stringify({ action: command === prompt ? 'prompt' : 'status', prompt: command, command: null }),
        });
      });

      const draft = `${prompt}\n/status`;
      await page.locator('#chat-prompt').fill(draft);
      await page.locator('#chat-submit').click();
      await fixture.waitForRequests(() => prepares, 1);
      const deadline = Date.now() + 10000;
      while (!fixture.clientMessages.some(message => message.type === 'start_session')) {
        if (Date.now() > deadline) throw new Error('The fake server did not receive the first prompt.');
        await page.waitForTimeout(25);
      }
      const start = fixture.clientMessages.find(message => message.type === 'start_session');
      assert.deepEqual(prepares, [prompt], 'the later line is not prepared before server acceptance');
      assert.equal(start.prompt, prompt, 'Claude receives the first slash prompt unchanged');
      assert.equal(start.provider, 'claude');
      assert.equal(await page.locator('#chat-prompt').inputValue(), draft);
      fixture.send({ type: 'session_status', sessionId: fixture.session.id, requestId: start.requestId, status: 'running' });
      await fixture.waitForRequests(() => prepares, 2);
      assert.deepEqual(prepares, [prompt, '/status']);
      await page.waitForFunction(() => document.querySelector('#chat-prompt').value === '');
      assert.equal(fixture.clientMessages.filter(message => message.type === 'start_session').length, 1);
      assert.deepEqual(fixture.errors, []);
    } finally {
      await fixture.close();
    }
  } finally {
    await browser.close();
  }
});
