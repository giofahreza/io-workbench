const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { test } = require('node:test');
const vm = require('node:vm');

function fixture() {
  const context = vm.createContext({ console, URL, URLSearchParams, setTimeout, clearTimeout });
  vm.runInContext(`
    const CHAT_MODES = new Set(["default", "plan", "accept-edits", "bypass"]);
    const state = { chatSessionId: 'claude-uuid', newChatRuntime: 'io_gateway', sessions: [], preferences: {} };
    const findChatSession = (id) => state.sessions.find((session) => session.id === id) || null;
  `, context);
  vm.runInContext(
    readFileSync(join(__dirname, '../static/app/chat/settings.js'), 'utf8'),
    context,
  );
  return (source) => vm.runInContext(source, context);
}

test('AC-021 web omits untouched Claude defaults while preserving deliberate false overrides', () => {
  const run = fixture();
  const request = (provider, values, selected = {}) => JSON.parse(run(
    `JSON.stringify(chatRequestSettingOverrides(${JSON.stringify(provider)}, ${JSON.stringify(values)}, ${JSON.stringify(selected)}))`,
  ));

  assert.deepEqual(request('claude', { mode: 'default', thinking: false, fast: false }), {});
  assert.deepEqual(request('claude', { mode: 'default', thinking: false, fast: false }, {
    mode: true,
    thinking: true,
  }), { mode: 'default', thinking: false });
  assert.deepEqual(request('claude', { mode: 'plan', thinking: true, fast: true }, {
    mode: true,
    thinking: true,
  }), {
    mode: 'plan',
    thinking: true,
  });
  assert.deepEqual(request('codex', { mode: 'default', thinking: false, fast: false }), {
    mode: 'default',
    thinking: false,
    fast: false,
  });
});

test('AC-023 Web keeps Claude settings scoped when switching Native and Gateway chats', () => {
  const run = fixture();
  run("state.preferences.chatSessionOverrides = { 'native-claude': { mode: 'plan', modeOverrideSelected: true } }");

  const nativeIntent = JSON.parse(run("JSON.stringify(chatSettingOverrideIntentForSession('native-claude'))"));
  const gatewayIntent = JSON.parse(run("JSON.stringify(chatSettingOverrideIntentForSession('gateway-claude'))"));
  assert.deepEqual(nativeIntent, { mode: true, thinking: false });
  assert.deepEqual(gatewayIntent, { mode: false, thinking: false });
  assert.deepEqual(JSON.parse(run(
    "JSON.stringify(chatRequestSettingOverrides('claude', { mode: 'default', thinking: false, fast: false }, chatSettingOverrideIntentForSession('gateway-claude')))",
  )), {});

  run("state.preferences.chatSessionOverrides['gateway-claude'] = { mode: 'default', modeOverrideSelected: true }");
  const selectedGateway = JSON.parse(run("JSON.stringify(chatSettingOverrideIntentForSession('gateway-claude'))"));
  assert.deepEqual(selectedGateway, { mode: true, thinking: false });
  assert.deepEqual(JSON.parse(run(
    "JSON.stringify(chatRequestSettingOverrides('claude', { mode: 'default', thinking: false, fast: false }, chatSettingOverrideIntentForSession('gateway-claude')))",
  )), { mode: 'default' });
  assert.deepEqual(JSON.parse(run("JSON.stringify(chatSettingOverrideIntentForSession('native-claude'))")), {
    mode: true,
    thinking: false,
  });
});

test('AC-019 Web route choices stay scoped to an unknown imported Claude session', () => {
  const run = fixture();
  run(`state.sessions = [{ id: 'claude-uuid', provider: 'claude', external: true, runtime: null, runtimePinned: false }]`);
  assert.equal(run('chatRuntimeForSession(findChatSession("claude-uuid"))'), null);
  run(`state.chatRuntimeChoices = { 'claude-uuid': 'native_cli' }`);
  assert.equal(run('chatRuntimeForSession(findChatSession("claude-uuid"))'), 'native_cli');
  assert.equal(run('chatRuntimeForSession({ id: "known", provider: "claude", external: true, runtime: "io_gateway" })'), 'io_gateway');
  assert.equal(run('chatRuntimeForSession(null, "new-chat")'), 'io_gateway');
});

test('AC-019 restoring an imported Claude session loads its selected route catalog', async () => {
  const requests = [];
  const modelSelect = { dataset: {}, options: [{ value: '' }], value: '', disabled: false, innerHTML: '' };
  const context = vm.createContext({
    console,
    URL,
    URLSearchParams,
    setTimeout,
    clearTimeout,
    qs: (selector) => selector === '#chat-model' ? modelSelect : null,
    safeLocalStorageSetJson: () => {},
    renderChatProviderPicker: () => {},
    updateChatComposerState: () => {},
    canLoadProtectedData: () => true,
    escapeHtml: (value) => String(value).replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('"', '&quot;'),
    api: async (url) => {
      requests.push(url);
      return {
        ready: true,
        provider: 'claude',
        runtime: 'io_gateway',
        models: ['cld:claude-sonnet-4-5'],
        sessionModel: 'cld:claude-sonnet-4-5',
      };
    },
  });
  vm.runInContext(`
    const CHAT_MODES = new Set(["default", "plan", "accept-edits", "bypass"]);
    const CHAT_EFFORTS = new Set(["low", "medium", "high", "xhigh"]);
    const CHAT_PROVIDERS = new Set(["codex", "claude", "gemini"]);
    const state = {
      chatSessionId: 'claude-uuid',
      newChatRuntime: 'native_cli',
      chatRuntimeChoices: { 'claude-uuid': 'io_gateway' },
      sessions: [{
        id: 'claude-uuid', provider: 'claude', external: true,
        runtime: null, runtimePinned: false,
      }],
      preferences: { chatCli: 'codex', chatProvider: 'codex' },
    };
    const findChatSession = (id) => state.sessions.find((session) => session.id === id) || null;
  `, context);
  vm.runInContext(
    readFileSync(join(__dirname, '../static/app/chat/settings.js'), 'utf8'),
    context,
  );

  vm.runInContext('loadSessionOverridesIntoState("claude-uuid", findChatSession("claude-uuid"))', context);
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(vm.runInContext('state.preferences.chatCli', context), 'claude');
  assert.equal(modelSelect.value, 'cld:claude-sonnet-4-5', JSON.stringify({
    requests,
    provider: vm.runInContext('state.preferences.chatCli', context),
    model: vm.runInContext('state.preferences.chatModel', context),
    generation: vm.runInContext('state.chatModelsGeneration', context),
    catalog: vm.runInContext('state.chatRouteCatalog', context),
  }));
  assert.equal(requests.length, 1);
  assert.match(requests[0], /provider=claude/);
  assert.match(requests[0], /sessionId=claude-uuid/);
  assert.match(requests[0], /runtime=io_gateway/);
});
