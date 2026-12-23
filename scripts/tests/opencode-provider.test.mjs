// node --test scripts/tests/opencode-provider.test.mjs
// Run the shipped plugin with the OpenCode hook-registration surface only;
// no CLI installation, credentials, model calls or project files required.
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { pathToFileURL } from 'node:url'

async function install(t) {
  const root = mkdtempSync(join(tmpdir(), 'futureos-test-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const sdk = join(root, 'node_modules', '@opencode', 'plugin')
  mkdirSync(sdk, { recursive: true })
  writeFileSync(join(sdk, 'package.json'), JSON.stringify({ type: 'module', exports: './index.js' }))
  writeFileSync(join(sdk, 'index.js'), 'export const Plugin = {define: spec => spec}')
  const path = join(root, 'plugin.mjs')
  copyFileSync(new URL('../../agent/src/llm/opencode/provider.js', import.meta.url), path)
  const { default: plugin } = await import(pathToFileURL(path).href)
  const hooks = new Map()
  const previous = process.env.FUTUREOS_REQUEST_DIR
  try {
    process.env.FUTUREOS_REQUEST_DIR = root
    await plugin.setup({ session: { hook: (kind, handler) => hooks.set(kind, handler) } })
  } finally {
    if (previous === undefined) delete process.env.FUTUREOS_REQUEST_DIR
    else process.env.FUTUREOS_REQUEST_DIR = previous
  }
  assert.ok(existsSync(join(root, 'ready')))
  return { root, hooks }
}

for (const kind of ['context', 'generate']) {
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
        ...(kind === 'context' ? { tools: { shell: {} } } : {}),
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
}
