const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { test } = require('node:test');
const vm = require('node:vm');

function fixture() {
  const context = vm.createContext({ console, URLSearchParams, Event, setTimeout, clearTimeout });
  vm.runInContext('function chatRuntimeForSession(session) { return session?.runtime ?? null; }', context);
  vm.runInContext(readFileSync(join(__dirname, '../static/app/chat/slash-commands.js'), 'utf8'), context);
  vm.runInContext(`
    const state = { chatSessionId: 'session-1', chatImages: [], preferences: { chatThinking: false } };
    const input = { value: '', selectionStart: 0, selectionEnd: 0, focus() {}, setAttribute() {}, dispatchEvent() {}, setSelectionRange(start, end) { this.selectionStart = start; this.selectionEnd = end; } };
    const menu = { hidden: true, replaceChildren() {}, append() {} };
    const goalCard = { hidden: true, dataset: {} };
    const goalHeading = { textContent: 'Current goal' };
    const goalSummary = { textContent: '' };
    const document = { createElement: () => ({ setAttribute() {}, addEventListener() {} }) };
    const promptAnswers = [], confirmationAnswers = [];
    const window = {
      alert: (message) => actions.push('alert:' + message),
      prompt: (message, value) => { actions.push('prompt:' + message); return promptAnswers.shift() ?? null; },
      confirm: (message) => { actions.push('confirm:' + message); return confirmationAnswers.shift() ?? false; },
    };
    const setChatPromptValue = (value) => { input.value = value; input.setSelectionRange(value.length, value.length); };
    const batchPrompts = [];
    const dispatchChatSlashBatchPrompt = (prompt, draft, commandContext) => new Promise((resolve) => batchPrompts.push({ prompt, draft, commandContext, resolve: () => resolve({ sessionId: state.chatSessionId }) }));
    const requests = [], errors = [], actions = [];
    let project = '/project', model = 'sonnet', provider = 'claude';
    let knownSession = null;
    const findChatSession = () => knownSession;
    const qs = (selector) => selector === '#chat-prompt' ? input
      : selector === '#chat-slash-commands' ? menu
      : selector === '#chat-goal-card' ? goalCard
      : selector === '#chat-goal-heading' ? goalHeading
      : selector === '#chat-goal-summary' ? goalSummary : null;
    const chatCliValue = () => provider;
    const chatModelValue = () => model;
    const chatEffortValue = () => 'high';
    const chatModeValue = () => 'accept-edits';
    const chatFastValue = () => true;
    const activeProjectPath = () => project;
    const stagedChatEdit = () => null;
    const api = (url, options) => new Promise((resolve, reject) => requests.push({ url, options, resolve, reject }));
    const showError = (error) => errors.push(error.message);
    const updateChatEmptyState = () => {};
    const clearChatPromptInput = () => { input.value = ''; actions.push('clear'); };
    const showToast = (message) => actions.push(message);
    const selectedRunningChatSession = () => false;
    const togglePromptConfigPanel = (open) => actions.push('models:' + open);
    const startNewChatForProject = async () => { actions.push('new'); state.chatSessionId = 'local-new'; };
    const compactChatSessionContext = async () => actions.push('compact');
    const pickChatSession = async (id) => { actions.push('pick:' + id); state.chatSessionId = id; };
  `, context);
  return (source) => vm.runInContext(source, context);
}

test('slash recognition excludes paths, inline text, escaped names and oversized tokens', () => {
  const run = fixture();
  assert.equal(run(`chatSlashName(" /plugin:check 'a b'")`), 'plugin:check');
  for (const value of ['/', '/tmp/project', '/file.md', 'explain /help', '\\/help', '/' + 'a'.repeat(161)]) {
    assert.equal(run(`chatSlashName(${JSON.stringify(value)})`), null, value);
  }
});

test('AC-006 parses newline-separated commands, ignores blank lines, and rejects mixed drafts', () => {
  const run = fixture();
  const parsed = (draft) => JSON.parse(run(`JSON.stringify(parseChatSlashDraft(${JSON.stringify(draft)}))`));
  assert.deepEqual(parsed('/status\n/goal pause /later\n\n/help'), {
    kind: 'commands', batch: true, commands: ['/status', '/goal pause /later', '/help'],
  });
  assert.deepEqual(parsed('\n/status\n\n'), { kind: 'commands', batch: false, commands: ['/status'] });
  assert.equal(parsed('ordinary prompt\n/goal pause').kind, 'ordinary');
  assert.equal(parsed('//literal\n/status').kind, 'ordinary');
  assert.equal(parsed('/status\nordinary text').kind, 'invalid');
  assert.equal(parsed('/status\n//literal').kind, 'invalid');
});

test('AC-007 suggestions and selection use the current line and preserve the rest of the draft', () => {
  const run = fixture();
  run(`
    chatSlashState.scope = JSON.stringify(chatSlashContext());
    chatSlashState.catalog = { commands: [
      { name: 'status', available: true },
      { name: 'start', available: true },
      { name: 'stop', available: true },
    ] };
    input.value = ${JSON.stringify('/status\n/st')};
    input.selectionStart = input.selectionEnd = input.value.length;
  `);
  assert.deepEqual(JSON.parse(run('JSON.stringify(chatSlashMatches().map((command) => command.name))')), ['status', 'start', 'stop']);
  run(`selectChatSlashCommand({ name: 'start', available: true })`);
  assert.equal(run('input.value'), '/status\n/start ');
  assert.equal(run('input.selectionStart'), '/status\n/start '.length);
  for (const text of ['/goal /st', '/tmp/project', 'explain /status']) {
    assert.equal(run(`chatSlashLineMatch(${JSON.stringify(text)})`), null, text);
  }
});

test('AC-008 command batches prepare and dispatch in line order', async () => {
  const run = fixture();
  run(`input.value = ${JSON.stringify('/status\n/mcp')}`);
  const pending = run('interceptChatSlashCommand(input.value)');
  assert.equal(run('requests[0].options.body.includes("/status")'), true);
  run(`requests[0].resolve({ action: 'status' })`);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(run('requests.length'), 2);
  assert.equal(run('requests[1].options.body.includes("/mcp")'), true);
  run(`requests[1].resolve({ action: 'mcp', message: 'fixture' })`);
  assert.equal(await pending, true);
  assert.equal(run('input.value'), '');
});

test('AC-008 waits for native prompt acceptance before preparing the next line', async () => {
  const run = fixture();
  run(`input.value = ${JSON.stringify('/plugin:one arg / path\n/status')}`);
  const pending = run('interceptChatSlashCommand(input.value)');
  run(`requests[0].resolve({ action: 'prompt' })`);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(run('requests[0].options.body.includes("/plugin:one arg / path")'), true);
  assert.equal(run('batchPrompts.length'), 1);
  assert.equal(run('requests.length'), 1);
  run(`batchPrompts[0].resolve()`);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(run('requests.length'), 2);
  assert.equal(run('requests[1].options.body.includes("/status")'), true);
  run(`requests[1].resolve({ action: 'status' })`);
  assert.equal(await pending, true);
});

test('AC-008 prompt batches advance only after matching server acceptance', async () => {
  const run = fixture();
  const accepted = run(`new Promise((resolve) => {
    state.chatSlashBatchTransport = {
      kind: 'queue', requestId: 'queue-1', sessionId: 'session-1', timer: null,
      resolve: () => { actions.push('accepted'); resolve(true); },
      reject: (error) => { actions.push('rejected:' + error.message); resolve(false); },
    };
  })`);
  assert.equal(run(`settleChatSlashBatchPrompt({ type: 'prompt_queue_status', action: 'queue', requestId: 'other', sessionId: 'session-1', status: 'queued' })`), false);
  assert.equal(run(`settleChatSlashBatchPrompt({ type: 'prompt_queue_status', action: 'queue', requestId: 'queue-1', sessionId: 'session-1', status: 'queued' })`), true);
  assert.equal(await accepted, true);
  assert.equal(run(`actions.includes('accepted')`), true);
});

test('AC-008 ignores session statuses until the batch start command has been sent', () => {
  const run = fixture();
  run(`state.chatSlashBatchTransport = { kind: null, requestId: 'start-1', sessionId: 'session-1' }`);
  assert.equal(run(`settleChatSlashBatchPrompt({ type: 'session_status', sessionId: 'session-1', status: 'running' })`), false);
});

test('AC-008 failed and cancelled batch commands retain the current and remaining lines', async () => {
  const run = fixture();
  run(`input.value = ${JSON.stringify('/status\n/mcp\n/goal')}`);
  let pending = run('interceptChatSlashCommand(input.value)');
  run(`requests[0].resolve({ action: 'status' })`);
  await new Promise((resolve) => setImmediate(resolve));
  run(`requests[1].reject(new Error('fixture failure'))`);
  assert.equal(await pending, true);
  assert.equal(run('input.value'), '/mcp\n/goal');

  run(`input.value = ${JSON.stringify('/status\n/goal')}; provider = 'codex'`);
  pending = run('interceptChatSlashCommand(input.value)');
  run(`requests[2].resolve({ action: 'status' })`);
  await new Promise((resolve) => setImmediate(resolve));
  run(`requests[3].resolve({ action: 'goal', command: { id: 'codex:goal' } })`);
  await new Promise((resolve) => setImmediate(resolve));
  run(`requests[4].resolve({ inputRequired: true, message: 'Enter an objective.' })`);
  assert.equal(await pending, true);
  assert.equal(run('input.value'), '/goal');
});

test('AC-008 declined goal confirmation retains the current and remaining batch lines', async () => {
  const run = fixture();
  run(`input.value = ${JSON.stringify('/goal replacement\n/status')}; provider = 'codex'; confirmationAnswers.push(false)`);
  const pending = run('interceptChatSlashCommand(input.value)');
  run(`requests[0].resolve({ action: 'goal', command: { id: 'codex:goal' } })`);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(run('requests.length'), 2);
  run(`requests[1].resolve({ confirmationRequired: true, message: 'Replace?', expectedGoalUpdatedAt: 123 })`);
  assert.equal(await pending, true);
  assert.equal(run('input.value'), '/goal replacement\n/status');
  assert.equal(run('requests.length'), 2);
});

test('persisted local-prefixed sessions retain their native command context', () => {
  const run = fixture();
  run(`state.chatSessionId = 'local-fixture'`);
  assert.equal(run('chatSlashContext().sessionId'), null);
  run(`knownSession = { id: 'local-fixture', messageCount: 2 }`);
  assert.equal(run('chatSlashContext().sessionId'), 'local-fixture');
});

test('Codex compaction accepts persisted local-prefixed chats, not unsent drafts', () => {
  const context = vm.createContext({ console });
  vm.runInContext(readFileSync(join(__dirname, '../static/app/chat/recovery.js'), 'utf8'), context);
  const run = (source) => vm.runInContext(source, context);
  run(`
    const state = { chatSessionId: 'local-fixture', chatRecoveryBySession: {}, chatProcessing: false };
    let session = null;
    const findChatSession = () => session;
    const cachedChatSession = () => null;
    const sessionProvider = (session) => session.provider;
    const chatCliValue = () => 'codex';
    const canLoadProtectedData = () => true;
    const selectedRunningChatSession = () => false;
    selectedChatIsStopping = () => false;
    const chatHistoryWindow = { sessionId: 'local-fixture', messages: [] };
  `);
  assert.equal(run('selectedChatCanManualCompact()'), false);
  run(`session = { id: 'local-fixture', provider: 'codex', messageCount: 2 }`);
  assert.equal(run('selectedChatCanManualCompact()'), true);
});

test('catalog requests coalesce and late results cannot overwrite a different project', async () => {
  const run = fixture();
  const first = run('loadChatSlashCatalog()');
  const repeated = run('loadChatSlashCatalog()');
  assert.equal(run('requests.length'), 1);
  run(`project = '/other'`);
  const next = run('loadChatSlashCatalog()');
  assert.equal(run('requests.length'), 2);
  run(`requests[1].resolve({ commands: [], revision: 'current' })`);
  await next;
  run(`requests[0].resolve({ commands: [], revision: 'stale' })`);
  await Promise.all([first, repeated]);
  assert.equal(run('chatSlashState.catalog.revision'), 'current');
});

test('unsupported commands preserve the draft and never fall through to a model turn', async () => {
  const run = fixture();
  run(`input.value = '/unknown-fixture'`);
  const pending = run(`interceptChatSlashCommand(input.value)`);
  run(`requests[0].reject(new Error('Unknown command'))`);
  assert.equal(await pending, true);
  assert.equal(run('input.value'), '/unknown-fixture');
  assert.equal(run('actions.length'), 0);
  assert.equal(run('errors[0]'), 'Unknown command');
});

test('late preparation and duplicate submits cannot clear a newer draft', async () => {
  const run = fixture();
  run(`input.value = '/status'`);
  const pending = run(`interceptChatSlashCommand(input.value)`);
  assert.equal(await run(`interceptChatSlashCommand(input.value)`), true);
  assert.equal(run('requests.length'), 1);
  run(`input.value = 'new draft'; requests[0].resolve({ action: 'status' })`);
  assert.equal(await pending, true);
  assert.equal(run('input.value'), 'new draft');
  assert.equal(run('actions.length'), 0);
});

test('late help discovery does not clear a draft edited after preparation', async () => {
  const run = fixture();
  run(`input.value = '/help'`);
  const pending = run('interceptChatSlashCommand(input.value)');
  run(`requests[0].resolve({ action: 'help' })`);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(run('requests.length'), 2);
  run(`input.value = 'new draft'; requests[1].resolve({ commands: [] })`);
  assert.equal(await pending, true);
  assert.equal(run('input.value'), 'new draft');
  assert.equal(run('actions.length'), 0);
});

test('validated native prompts fall through unchanged; model actions reveal configuration', async () => {
  const run = fixture();
  run(`input.value = '/plugin:check file'`);
  const prompt = run(`interceptChatSlashCommand(input.value)`);
  run(`requests[0].resolve({ action: 'prompt' })`);
  assert.equal(await prompt, false);
  assert.equal(run('input.value'), '/plugin:check file');
  run(`input.value = '/model'`);
  const model = run(`interceptChatSlashCommand(input.value)`);
  run(`requests[1].resolve({ action: 'model' })`);
  assert.equal(await model, true);
  assert.equal(run(`actions.includes('models:true')`), true);
  assert.equal(run('input.value'), '');
});

test('keyboard selection handles arrows, Tab, Enter and Escape, and yields when nothing matches', () => {
  const run = fixture();
  run(`
    chatSlashState.scope = JSON.stringify(chatSlashContext());
    chatSlashState.catalog = { commands: [
      { name: 'help', description: 'Help', available: true, source: 'workbench', verified: true },
      { name: 'history', description: 'History', available: true, source: 'workbench', verified: true },
    ] };
    input.value = '/h';
    input.selectionStart = input.selectionEnd = input.value.length;
    menu.hidden = false;
    const key = (name) => {
      const event = { key: name, isComposing: false, shiftKey: false, prevented: false, preventDefault() { this.prevented = true; } };
      return JSON.stringify({ handled: handleChatSlashKeydown(event), prevented: event.prevented });
    };
  `);
  assert.equal(run(`key('ArrowDown')`), '{"handled":true,"prevented":true}');
  assert.equal(run('chatSlashState.selected'), 1);
  assert.equal(run(`key('ArrowUp')`), '{"handled":true,"prevented":true}');
  assert.equal(run('chatSlashState.selected'), 0);
  assert.equal(run(`key('Tab')`), '{"handled":true,"prevented":true}');
  assert.equal(run('input.value'), '/help ');
  run(`input.value = '/h'; input.selectionStart = input.selectionEnd = input.value.length; chatSlashState.selected = 1; menu.hidden = false`);
  assert.equal(run(`key('Enter')`), '{"handled":true,"prevented":true}');
  assert.equal(run('input.value'), '/history ');
  run(`input.value = '/h'; input.selectionStart = input.selectionEnd = input.value.length; menu.hidden = false`);
  assert.equal(run(`key('Escape')`), '{"handled":true,"prevented":true}');
  assert.equal(run('chatSlashState.hiddenFor'), run('chatSlashInputMatch().key'));
  assert.equal(run('menu.hidden'), true);
  assert.equal(run(`key('Enter')`), '{"handled":false,"prevented":false}');
  run(`input.value = '/zzz'; input.selectionStart = input.selectionEnd = input.value.length; chatSlashState.hiddenFor = null; menu.hidden = false`);
  assert.equal(run(`key('Enter')`), '{"handled":false,"prevented":false}');
});

test('attachments block real commands but not slash prose', async () => {
  const run = fixture();
  run(`state.chatImages = [{}]; input.value = '/tmp is full'`);
  const prose = run('interceptChatSlashCommand(input.value)');
  run(`requests[0].resolve({ action: 'prompt', prompt: input.value, command: null })`);
  assert.equal(await prose, false);
  assert.equal(run('errors.length'), 0);
  run(`input.value = '/init'`);
  const command = run('interceptChatSlashCommand(input.value)');
  run(`requests[1].resolve({ action: 'prompt', prompt: '/init', command: { name: 'init' } })`);
  assert.equal(await command, true);
  assert.equal(run('errors[0]'), 'Send commands separately from attachments or edit-from-here.');
  assert.equal(run('input.value'), '/init');
});

test('mcp shows the server message and clears the draft', async () => {
  const run = fixture();
  run(`input.value = '/mcp'`);
  const pending = run('interceptChatSlashCommand(input.value)');
  run(`requests[0].resolve({ action: 'mcp', message: 'github — connected', command: { name: 'mcp' } })`);
  assert.equal(await pending, true);
  assert.equal(run(`actions.includes('alert:github — connected')`), true);
  assert.equal(run('input.value'), '');
});

test('Codex goal input dispatches to the native endpoint and adopts the created session', async () => {
  const run = fixture();
  run(`input.value = '/goal'; provider = 'codex'; promptAnswers.push('review this project')`);
  const pending = run('interceptChatSlashCommand(input.value)');
  run(`requests[0].resolve({ action: 'goal', command: { id: 'codex:goal' } })`);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(run('requests.length'), 2);
  assert.equal(run('requests[1].url'), '/api/chat/commands/goal');
  run(`requests[1].resolve({ inputRequired: true, inputValue: '', message: 'Enter an objective.' })`);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(run('requests.length'), 3);
  assert.equal(run('requests[2].url'), '/api/chat/commands/goal');
  assert.equal(run(`JSON.parse(requests[2].options.body).prompt`), '/goal review this project');
  assert.equal(run(`JSON.parse(requests[2].options.body).mode`), 'accept-edits');
  run(`requests[2].resolve({ message: 'Goal active', sessionId: 'session-2' })`);
  assert.equal(await pending, true);
  assert.equal(run('state.chatSessionId'), 'session-2');
  assert.equal(run('input.value'), '');
  assert.equal(run('goalCard.hidden'), false);
  assert.equal(run('goalCard.dataset.sessionId'), 'session-2');
  assert.equal(run('goalSummary.textContent'), 'Goal active');
  assert.equal(run(`requests.some((request) => request.url === '/api/chat/commands/prepare' && request.options.body.includes('start_session'))`), false);
});

test('AC-014 restores a session goal into the chat page without creating a turn', async () => {
  const run = fixture();
  run(`provider = 'codex'; model = 'gpt-5.3-codex'; knownSession = { id: 'session-1', runtime: 'native_cli' }`);
  const pending = run(`loadChatGoalForSession('session-1')`);
  assert.equal(run('requests[0].url'), '/api/chat/commands/goal');
  assert.equal(run(`JSON.parse(requests[0].options.body).prompt`), '/goal');
  run(`requests[0].resolve({ message: 'Goal active\\n\\nwrite 1-50\\n\\nTime used: 0s · Tokens: 0' })`);
  await pending;
  assert.equal(run('goalCard.hidden'), false);
  assert.equal(run('goalCard.dataset.sessionId'), 'session-1');
  assert.equal(run('goalSummary.textContent'), 'Goal active\n\nwrite 1-50\n\nTime used: 0s · Tokens: 0');
  assert.equal(run('batchPrompts.length'), 0);
});

test('AC-015 restores an IO Gateway session goal into the chat page', async () => {
  const run = fixture();
  run(`state.chatSessionId = 'gateway-session-1'; provider = 'codex'; model = 'cod:gpt-5.3-codex'; knownSession = { id: 'gateway-session-1', runtime: 'io_gateway', model: 'cod:gpt-5.3-codex' }`);
  const pending = run(`loadChatGoalForSession('gateway-session-1')`);
  assert.equal(run('requests[0].url'), '/api/chat/commands/goal');
  const body = run('JSON.parse(requests[0].options.body)');
  assert.equal(body.sessionId, 'gateway-session-1');
  assert.equal(body.requestedRuntime, 'io_gateway');
  run(`requests[0].resolve({ message: ${JSON.stringify('Goal active\n\nwrite 1-50')} })`);
  await pending;
  assert.equal(run('goalCard.hidden'), false);
  assert.equal(run('goalCard.dataset.sessionId'), 'gateway-session-1');
  assert.equal(run('goalSummary.textContent'), 'Goal active\n\nwrite 1-50');
});

test('goal input and replacement cancellation preserve the composer draft', async () => {
  const run = fixture();
  run(`input.value = '/goal'; provider = 'codex'`);
  let pending = run('interceptChatSlashCommand(input.value)');
  run(`requests[0].resolve({ action: 'goal', command: { id: 'codex:goal' } })`);
  await new Promise((resolve) => setImmediate(resolve));
  run(`requests[1].resolve({ inputRequired: true, message: 'Enter an objective.' })`);
  assert.equal(await pending, true);
  assert.equal(run('input.value'), '/goal');

  run(`input.value = '/goal replacement'; confirmationAnswers.push(false)`);
  pending = run('interceptChatSlashCommand(input.value)');
  run(`requests[2].resolve({ action: 'goal', command: { id: 'codex:goal' } })`);
  await new Promise((resolve) => setImmediate(resolve));
  run(`requests[3].resolve({ confirmationRequired: true, message: 'Replace?', expectedGoalUpdatedAt: 123 })`);
  assert.equal(await pending, true);
  assert.equal(run('input.value'), '/goal replacement');
  assert.equal(run('requests.length'), 4);
});

test('empty goal objectives are rejected without sending a second goal request', async () => {
  const run = fixture();
  run(`input.value = '/goal'; provider = 'codex'; promptAnswers.push('')`);
  let pending = run('interceptChatSlashCommand(input.value)');
  run(`requests[0].resolve({ action: 'goal', command: { id: 'codex:goal' } })`);
  await new Promise((resolve) => setImmediate(resolve));
  run(`requests[1].resolve({ inputRequired: true, inputValue: '', message: 'Enter an objective.' })`);
  assert.equal(await pending, true);
  assert.equal(run('requests.length'), 2);
  assert.equal(run('input.value'), '/goal');
  assert.equal(run('errors[0]'), 'Goal objective must not be empty.');

  run(`input.value = '/goal edit'; promptAnswers.push('   ')`);
  pending = run('interceptChatSlashCommand(input.value)');
  run(`requests[2].resolve({ action: 'goal', command: { id: 'codex:goal' } })`);
  await new Promise((resolve) => setImmediate(resolve));
  run(`requests[3].resolve({ inputRequired: true, inputValue: 'Existing objective', message: 'Edit the goal.' })`);
  assert.equal(await pending, true);
  assert.equal(run('requests.length'), 4);
  assert.equal(run('input.value'), '/goal edit');
  assert.equal(run('errors[1]'), 'Goal objective must not be empty.');
});

test('goal objectives over 4,000 Unicode characters are rejected before dispatch', async () => {
  const run = fixture();
  run(`input.value = '/goal'; provider = 'codex'; promptAnswers.push('💡'.repeat(4001))`);
  const pending = run('interceptChatSlashCommand(input.value)');
  run(`requests[0].resolve({ action: 'goal', command: { id: 'codex:goal' } })`);
  await new Promise((resolve) => setImmediate(resolve));
  run(`requests[1].resolve({ inputRequired: true, inputValue: '', message: 'Enter an objective.' })`);
  assert.equal(await pending, true);
  assert.equal(run('requests.length'), 2);
  assert.equal(run('input.value'), '/goal');
  assert.equal(run('errors[0]'), 'Goal objective must be 4,000 characters or fewer.');
});

test('failed goal operations preserve the command draft and report the error', async () => {
  const run = fixture();
  run(`input.value = '/goal objective'; provider = 'codex'`);
  const pending = run('interceptChatSlashCommand(input.value)');
  run(`requests[0].resolve({ action: 'goal', command: { id: 'codex:goal' } })`);
  await new Promise((resolve) => setImmediate(resolve));
  run(`requests[1].reject(new Error('Codex app-server failed'))`);
  assert.equal(await pending, true);
  assert.equal(run('input.value'), '/goal objective');
  assert.equal(run('errors[0]'), 'Codex app-server failed');
});

test('new and clear switch to a local draft without deleting server history', async () => {
  const run = fixture();
  run(`input.value = '/clear'`);
  const pending = run('interceptChatSlashCommand(input.value)');
  run(`requests[0].resolve({ action: 'new' })`);
  assert.equal(await pending, true);
  assert.equal(run('state.chatSessionId'), 'local-new');
  assert.equal(run('requests.length'), 1);
  assert.equal(run(`requests[0].url`), '/api/chat/commands/prepare');
});
