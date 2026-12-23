// Offline contract tests for the real plugin. Only the OpenCode loader is stubbed.
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'

const source = readFileSync(new URL('../../../agent/src/llm/opencode/provider.js', import.meta.url), 'utf8')
const model = { providerID: 'opencode-go', id: 'demo', variant: 'high' }
const call = { type: 'tool-call', id: 'call1', name: 'fos_read', input: { path: 'a' }, providerExecuted: false }
const opaque = { type: 'reasoning', providerMetadata: { example: {} } }

async function setup(t, responses = true) {
  const root = mkdtempSync(join(tmpdir(), 'opencode-test-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const src = source.replace("import { Plugin } from '@opencode/plugin'", 'const Plugin = { define: x => x }')
    .replace('__FUTUREOS_REQUEST_DIR__', () => JSON.stringify(root))
  const { default: plugin } = await import(`data:text/javascript;base64,${Buffer.from(src).toString('base64')}`)
  writeFileSync(join(root, 'cache.json'), JSON.stringify({ ...model, key: 'test' }))
  writeFileSync(join(root, 'tools.json'), JSON.stringify({ fos_read: {} }))
  const hooks = {}
  const row = { id: model.id, package: responses ? '@opencode/ai/providers/openai/responses' : 'other' }
  await plugin.setup({
    session: { hook: (name, handler) => { hooks[name] = handler } },
    model: { transform: fn => fn({ list: () => [row], update: () => {} }) },
    tool: { transform: fn => fn({ add: () => {} }) },
  })
  return (change = () => {}) => {
    const id = `futureos-${randomUUID()}`
    const request = { kind: 'context', model, session: 's', checkpoints: ['m1', 'm2'], messages: [
      { role: 'assistant', content: [call] },
      { role: 'tool', content: [{ type: 'tool-result', result: 'host' }] },
      { role: 'assistant', content: [{ ...call, id: 'call2' }] },
    ] }
    const event = { sessionID: 's', model, tools: { fos_read: {} }, messages: structuredClone([
      { id: 'm1', role: 'assistant', content: [opaque, call] },
      { role: 'tool', content: [{ type: 'tool-result', result: 'placeholder' }] },
      { id: 'm2', role: 'assistant', content: [opaque, { ...call, id: 'call2' }] },
      { role: 'user', content: [{ type: 'text', text: id }] },
    ]) }
    change(event, request)
    writeFileSync(join(root, id), JSON.stringify(request))
    return { event, request, run: () => hooks.context(event) }
  }
}

test('only verified Responses tool checkpoints survive, never CLI results or automatic follow-ups', async t => {
  const prepare = await setup(t)
  const { event, run } = prepare()
  run()
  assert.deepEqual(event.messages[0].content, [opaque, call])
  assert.deepEqual(event.messages[2].content, [opaque, { ...call, id: 'call2' }])
  assert.equal(event.messages[1].content[0].result, 'host')
  assert.throws(run)
  assert.throws(prepare(e => { e.sessionID = 'another' }).run, /route changed/)
})

test('any mismatch leaves the entire host replay intact', async t => {
  const prepare = await setup(t)
  for (const change of [
    e => { e.messages[2].id = 'other' },
    e => { e.messages[2].content[1].input.path = 'different' },
    e => { e.messages[2].content[1].id = 'unrelated' },
    e => { e.messages[2].content[1].providerExecuted = true },
    e => { e.messages[2].content.push({ type: 'text', text: 'foreign' }) },
    e => { delete e.messages[2].content[0].providerMetadata },
    (_, request) => { request.messages.shift() },
    (_, request) => { delete request.checkpoints },
  ]) {
    const { event, request, run } = prepare(change)
    run()
    assert.deepEqual(event.messages, request.messages)
  }
  const other = (await setup(t, false))()
  other.run()
  assert.deepEqual(other.event.messages, other.request.messages)
})
