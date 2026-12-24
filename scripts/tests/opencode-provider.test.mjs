// node --test scripts/tests/opencode-provider.test.mjs
// Run the shipped plugin with the OpenCode hook-registration surface only;
// no CLI installation, credentials, model calls or project files required.
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { readFileSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { pathToFileURL } from 'node:url'

async function install(t, tools = {}, hint = null, rows = []) {
  const root = mkdtempSync(join(tmpdir(), 'futureos-test-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const sdk = join(root, 'node_modules', '@opencode', 'plugin')
  mkdirSync(sdk, { recursive: true })
  writeFileSync(join(sdk, 'package.json'), JSON.stringify({ type: 'module', exports: './index.js' }))
  writeFileSync(join(sdk, 'index.js'), 'export const Plugin = {define: spec => spec}')
  const path = join(root, 'plugin.mjs')
  const compiled = readFileSync(new URL('../../agent/src/llm/opencode/provider.js', import.meta.url), 'utf8')
    .replace('__FUTUREOS_REQUEST_DIR__', () => JSON.stringify(root))
  writeFileSync(path, compiled)
  const { default: plugin } = await import(pathToFileURL(path).href)
  const hooks = new Map()
  const aliases = new Map()
  writeFileSync(join(root, 'tools.json'), JSON.stringify(tools))
  writeFileSync(join(root, 'cache.json'), JSON.stringify(hint))
  const previous = process.env.FUTUREOS_REQUEST_DIR
  try {
    process.env.FUTUREOS_REQUEST_DIR = root
    await plugin.setup({
      model: { transform: callback => callback({
        list: provider => rows.filter(m => m.providerID === provider),
        update: (provider, id, update) => update(rows.find(m => m.id === id && m.providerID === provider)),
      }) },
      tool: { transform: callback => callback({ add: spec => aliases.set(spec.name, spec) }) },
      session: { hook: (kind, handler) => hooks.set(kind, handler) },
    })
  } finally {
    if (previous === undefined) delete process.env.FUTUREOS_REQUEST_DIR
    else process.env.FUTUREOS_REQUEST_DIR = previous
  }
  assert.ok(existsSync(join(root, 'ready')))
  return { root, hooks, aliases }
}

const kind = 'context'
test(`${kind}: replace CLI context, preserve image order and consume each handle once`, async t => {
  const { root, hooks } = await install(t)
  const model = { providerID: 'opencode-go', id: 'test', variant: 'low' }
  for (const system of ['Host instructions', '']) {
    const id = `futureos-${randomUUID()}`
    const path = join(root, id)
    const image = n => ({ type: 'media', media: { name: n } })
    const images = [image(1), image(2)]
    const request = { kind, session: 's', model, system, messages: [{ role: 'user', content: [
      { type: 'text', text: 'actual user' }, { type: 'image', index: 0 }, { type: 'image', index: 1 },
    ] }] }
    const event = () => ({
      sessionID: 's', model, system: [{ type: 'text', text: 'CLI instructions' }],
      tools: { shell: {} },
      messages: [{ role: 'assistant', content: [{ type: 'text', text: 'stale' }] },
        { role: 'user', content: [{ type: 'text', text: id }, ...images, { type: 'text', text: 'CLI hint' }] }],
    })
    const dispatch = hooks.get(kind)
    const input = event()
    writeFileSync(path, JSON.stringify(request))
    dispatch(input)
    assert.deepEqual(input.system, system ? [{ type: 'text', text: system }] : [])
    assert.deepEqual(input.messages, [{ role: 'user', content: [{ type: 'text', text: 'actual user' }, ...images] }])
    assert.deepEqual(input.tools ?? {}, {})
    assert.ok(!existsSync(path) && existsSync(`${path}.used`))
    assert.throws(() => dispatch(event()))
    for (const patch of [{ session: 'other' }, { model: { ...model, variant: 'high' } }, { messages: [] }]) {
      writeFileSync(path, JSON.stringify({ ...request, ...patch }))
      assert.throws(() => dispatch(event()), /route changed|Unexpected provider image/)
    }
  }
})

test('tool names are scoped to host stubs; a follow-up cannot reuse a handle', async t => {
  const tools = { fos_read: { description: 'Read via host', input: { type: 'object' } } }
  const { root, hooks, aliases } = await install(t, tools)
  assert.deepEqual([...aliases.keys()], ['fos_read'])
  assert.deepEqual(await aliases.get('fos_read').execute({}), { content: 'pending-futureos' })
  const id = `futureos-${randomUUID()}`
  const model = { providerID: 'opencode', id: 'demo' }
  const event = { sessionID: 's', model, system: [], tools: { shell: {}, fos_read: {} },
    messages: [{ role: 'user', content: [{ type: 'text', text: id }] }] }
  writeFileSync(join(root, id), JSON.stringify({ kind, session: 's', model, messages: [], system: '' }))
  hooks.get(kind)(event)
  assert.deepEqual(event.tools, tools)
  assert.throws(() => hooks.get(kind)(event), /Unexpected provider request/)
})

test('native tool identifiers cannot be registered', async t => {
  await assert.rejects(install(t, { shell: {} }), /Invalid host alias/)
})


test('cache overlay is scoped to the exact compatible model without touching its peers', async t => {
  const hint = { providerID: 'opencode-go', id: 'demo', key: 'opaque-test-key' }
  const selected = { providerID: 'opencode-go', id: 'demo', package: '@opencode/ai/providers/openai-compatible/responses', body: { store: false } }
  const standard = { ...selected, providerID: 'opencode' }
  const other = { ...selected, id: 'another' }
  await install(t, {}, hint, [selected, standard, other])
  assert.deepEqual(selected.body, { store: false, prompt_cache_key: hint.key })
  assert.deepEqual(standard.body, { store: false })
  assert.deepEqual(other.body, { store: false })
})

test('explicit user keys, opt-outs and unknown protocols are preserved', async t => {
  const hint = { providerID: 'opencode', id: 'demo', key: 'opaque-test-key' }
  const base = { providerID: 'opencode', id: 'demo', package: '@opencode/ai/providers/openai/responses' }
  for (const row of [
    { ...base, body: { prompt_cache_key: 'user' } }, { ...base, body: { prompt_cache_key: null } },
    { ...base, compatibility: { supportsPromptCacheKey: false } },
    { ...base, package: '@opencode/ai/providers/anthropic' }, { ...base, package: 'unknown' },
  ]) {
    const original = structuredClone(row)
    await install(t, {}, hint, [row])
    assert.deepEqual(row, original)
  }
  const capable = { ...base, package: 'compatible', compatibility: { supportsPromptCacheKey: true } }
  await install(t, {}, hint, [capable])
  assert.equal(capable.body.prompt_cache_key, hint.key)
  await install(t, {}, null, [base])
  assert.equal(base.body, undefined)
})

test('the context hook applies a host output budget as maxTokens without changing the prompt or raising the CLI limit', async t => {
  const { root, hooks } = await install(t)
  const model = { providerID: 'opencode-go', id: 'test' }
  const clamp = async (host, cli, expected, system = 'Host instructions') => {
    const id = `futureos-${randomUUID()}`
    const request = { kind: 'context', session: 's', model, system, messages: [{ role: 'user', content: [{ type: 'text', text: 'actual' }] }], ...(host === undefined ? {} : { options: { maxTokens: host } }) }
    writeFileSync(join(root, id), JSON.stringify(request))
    const event = { sessionID: 's', model, tools: {}, system: [], options: cli === undefined ? {} : { maxTokens: cli }, messages: [{ role: 'user', content: [{ type: 'text', text: id }] }] }
    hooks.get('context')(event)
    assert.deepEqual(event.system, system ? [{ type: 'text', text: system }] : [])
    assert.equal(event.messages[0].content[0].text, 'actual')
    assert.equal(event.options.maxTokens, expected)
  }
  await clamp(1024, 32000, 1024)
  await clamp(1024, undefined, 1024)
  await clamp(8000, 4096, 4096)
  await clamp(undefined, 32000, 32000)
  await clamp(undefined, undefined, undefined)
  await clamp(0, 32000, 32000)
  await clamp(-1, 32000, 32000)
  await clamp(1.5, 32000, 32000)
  await clamp('1024', 32000, 32000)
  await clamp(1024, 4096, 1024, '')
})
