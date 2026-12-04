const assert = require('node:assert/strict');
const { test } = require('node:test');
const { providerServer, until } = require('./fixtures/provider-server.cjs');

test('gateway Codex and Claude turns preserve explicit effort across an existing session', { timeout: 90000 }, async () => {
  const fixture = await providerServer();
  try {
    await fixture.install('codex');
    await fixture.install('claude');
    await fixture.configure();
    const socket = await fixture.websocket();
    for (const [provider, model] of [['codex', 'cod:gpt-test'], ['claude', 'cld:sonnet-test']]) {
      const catalog = await fixture.models(provider, '&runtime=io_gateway');
      assert.equal(catalog.gatewayEffortOverrideVersion, 1);
      for (const effort of ['low', 'high']) {
        const sessionId = `gateway-effort-${provider}`;
        const offset = socket.events.length;
        socket.socket.send(JSON.stringify({ type: 'start_session', provider, sessionId,
          requestId: `${sessionId}-${effort}`, runtime: 'io_gateway', model, effortOverride: effort,
          projectPath: fixture.project, prompt: 'Local effort fixture' }));
        const result = await until(() => socket.events.slice(offset).find(event => event.sessionId === sessionId &&
          (event.type === 'chat_setup_required' || event.type === 'error' ||
            event.type === 'session_status' && ['completed', 'failed'].includes(event.status))), sessionId, 30000);
        assert.equal(result.type, 'session_status', JSON.stringify(result));
        assert.equal(result.status, 'completed');
        const launch = (await fixture.records()).filter(record => record.provider === provider).at(-1);
        if (provider === 'codex') assert.ok(launch.args.includes(`model_reasoning_effort="${effort}"`));
        else assert.equal(launch.args[launch.args.indexOf('--effort') + 1], effort);
      }
    }
    const offset = socket.events.length;
    socket.socket.send(JSON.stringify({ type: 'start_session', provider: 'claude', sessionId: 'invalid-effort',
      requestId: 'invalid-effort-request', runtime: 'io_gateway', model: 'cld:sonnet-test',
      effortOverride: 'ultra', projectPath: fixture.project, prompt: 'Must not execute' }));
    const rejection = await until(() => socket.events.slice(offset).find(event => event.type === 'chat_setup_required' &&
      event.sessionId === 'invalid-effort'), 'invalid effort rejection', 30000);
    assert.equal(rejection.code, 'chat_effort_unavailable');
    assert.equal((await fixture.records()).length, 4);
  } finally {
    await fixture.close();
  }
});
