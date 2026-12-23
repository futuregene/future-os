// Private OpenCode v2 server plugin. Prompt text is a one-shot ID.
// The CLI normally appends agent, project and environment
// instructions, even with every native tool denied. Replace the whole request.
import { Plugin } from '@opencode/plugin'
import { readFileSync, unlinkSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

export default Plugin.define({
  id: 'futureos-provider',
  async setup(ctx) {
    const root = process.env.FUTUREOS_REQUEST_DIR
    if (!root) throw new Error('Missing private request directory')
    // Native sessions are disposable. A private worker serves exactly one
    // host conversation and model. Override only known cache-capable routes,
    // never the user's route, storage policy, headers or explicit cache key.
    const hint = JSON.parse(readFileSync(join(root, 'cache.json'), 'utf8'))
    if (hint && ctx.model?.transform) {
      await ctx.model.transform(editor => {
        const row = editor.list(hint.providerID).find(m => m.id === hint.id)
        if (!row || row.compatibility?.supportsPromptCacheKey === false) return
        const responses = ['@opencode/ai/providers/openai/responses',
          '@opencode/ai/providers/openai-compatible/responses'].includes(row.package)
        if (!responses && row.compatibility?.supportsPromptCacheKey !== true) return
        if (row.body && Object.hasOwn(row.body, 'prompt_cache_key')) return
        editor.update(hint.providerID, hint.id, draft => {
          draft.body = { prompt_cache_key: hint.key, ...draft.body }
        })
      })
    }
    // Register inert aliases, never OpenCode executors. The one-shot context
    // guard also refuses the CLI's automatic follow-up before model dispatch.
    const tools = JSON.parse(readFileSync(join(root, 'tools.json'), 'utf8'))
    await ctx.tool.transform(editor => {
      for (const [name, schema] of Object.entries(tools)) {
        if (!/^fos_[a-zA-Z0-9_-]+$/.test(name)) throw new Error('Invalid host alias')
        editor.add({ ...schema, name, execute: async () => ({ content: 'pending-futureos' }) })
      }
    })
    const kind = 'context'
    await ctx.session.hook(kind, event => {
      const input = event.messages.at(-1)?.content
      const id = input?.find(part => part.type === 'text')?.text
      if (typeof id !== 'string' || !/^futureos-[a-f0-9-]{36}$/.test(id))
        throw new Error('Unexpected provider request')
      const path = join(root, id)
      const request = JSON.parse(readFileSync(path, 'utf8'))
      unlinkSync(path)
      if (request.kind !== kind || request.session !== event.sessionID ||
          request.model.id !== event.model.id || request.model.providerID !== event.model.providerID ||
          (request.model.variant && request.model.variant !== event.model.variant))
        throw new Error('Provider route changed')
      // Reuse only the CLI's decoded media objects. Never forward CLI text,
      // attachment descriptions or any previous messages it synthesized.
      const media = input.filter(part => part.type === 'media')
      let next = 0
      for (const message of request.messages) {
        message.content = message.content.map(part => {
          if (part.type !== 'image') return part
          if (part.index !== next || !media[next]) throw new Error('Missing provider image')
          return media[next++]
        })
      }
      if (next !== media.length) throw new Error('Unexpected provider image')
      event.system = request.system ? [{ type: 'text', text: request.system }] : []
      event.messages = request.messages
      if (Object.keys(tools).some(name => !Object.hasOwn(event.tools, name)))
        throw new Error('Missing host tool')
      event.tools = structuredClone(tools)
      writeFileSync(path + '.used', '', { flag: 'wx' })
    })
    // This process only transports generations, never an auxiliary agent task.
    await ctx.session.hook('title', event => { event.result = { title: 'FutureOS' } })
    await ctx.session.hook('compaction', event => { event.result = { summary: '' } })
    writeFileSync(join(root, 'ready'), '', { flag: 'wx' })
  },
})
