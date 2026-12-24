// Private OpenCode v2 server plugin. Prompt text is a one-shot ID.
// The CLI normally appends agent, project and environment
// instructions, even with every native tool denied. Replace the whole request.
import { Plugin } from '@opencode/plugin'
import { readFileSync, unlinkSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { isDeepStrictEqual } from 'node:util'

// The Responses driver checks the previous output items against the replayed
// prefix before sending a delta. Keep opaque protocol parts inside OpenCode:
// never copy them into FutureOS history or import CLI text or tool results.
function restoreCheckpoints(request, messages) {
  const ids = request.checkpoints
  if (!ids?.length) return
  const native = messages.filter(m => m.role === 'assistant')
  const host = request.messages.filter(m => m.role === 'assistant').slice(-ids.length)
  if (native.length !== ids.length || host.length !== ids.length) return
  const replacements = []
  for (const [i, message] of native.entries()) {
    if (!message.id || message.id !== ids[i]) return
    if (message.content.some(p => p.type === 'reasoning' && !p.providerMetadata)) return
    const calls = message.content.filter(p => p.type !== 'reasoning')
    if (!calls.length || calls.length !== host[i].content.length) return
    for (const [j, call] of calls.entries()) {
      const part = host[i].content[j]
      if (call.type !== 'tool-call' || part.type !== 'tool-call' || call.providerExecuted || part.providerExecuted ||
          call.id !== part.id || call.name !== part.name || !isDeepStrictEqual(call.input, part.input)) return
    }
    let j = 0
    replacements.push(message.content.map(p => p.type === 'reasoning' ? p : host[i].content[j++]))
  }
  for (const [i, parts] of replacements.entries()) host[i].content = parts
}

export default Plugin.define({
  id: 'futureos-provider',
  async setup(ctx) {
    const root = __FUTUREOS_REQUEST_DIR__
    if (!root) throw new Error('Missing private request directory')
    // Native sessions are disposable. Each private Location serves one
    // host conversation and model. Override only known cache-capable routes,
    // never the user's route, storage policy, headers or explicit cache key.
    const hint = JSON.parse(readFileSync(join(root, 'cache.json'), 'utf8'))
    let useResponses = false
    if (hint && ctx.model?.transform) {
      await ctx.model.transform(editor => {
        const row = editor.list(hint.providerID).find(m => m.id === hint.id)
        if (!row || row.compatibility?.supportsPromptCacheKey === false) return
        const responses = ['@opencode/ai/providers/openai/responses',
          '@opencode/ai/providers/openai-compatible/responses'].includes(row.package)
        useResponses = responses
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
      if (useResponses) restoreCheckpoints(request, event.messages)
      event.system = request.system ? [{ type: 'text', text: request.system }] : []
      event.messages = request.messages
      if (Object.keys(tools).some(name => !Object.hasOwn(event.tools, name)))
        throw new Error('Missing host tool')
      event.tools = structuredClone(tools)
      // Model-facing ceiling, not text: only lower a positive host budget.
      // An absent or invalid value leaves the CLI's context-fitted limit alone.
      const budget = request.options?.maxTokens
      if (Number.isSafeInteger(budget) && budget > 0) {
        event.options.maxTokens = Math.min(event.options?.maxTokens ?? Infinity, budget)
      }
      writeFileSync(path + '.used', '', { flag: 'wx' })
    })
    // This process only transports generations, never an auxiliary agent task.
    await ctx.session.hook('title', event => { event.result = { title: 'FutureOS' } })
    await ctx.session.hook('compaction', event => { event.result = { summary: '' } })
    writeFileSync(join(root, 'ready'), '', { flag: 'wx' })
  },
})
