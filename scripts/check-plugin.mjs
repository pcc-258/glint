#!/usr/bin/env node
/**
 * Load the plugin against a stub DSH context.
 *
 * This catches the failure modes that only appear at load time — schema
 * rejection, a tool name collision, a handler missing for a declared tool —
 * without needing a full DSH boot or a model turn.
 *
 *   node scripts/check-plugin.mjs
 */
import { apply, name, inject } from '../index.js'
import { tools } from '../lib/tool-schemas.js'
import { accessTools } from '../lib/scope-schemas.js'
import { cursorThemeTools } from '../lib/cursor-schemas.js'
import { toJsonSchema } from '../lib/schema-adapter.js'

let failures = 0
const check = (label, condition, detail) => {
  if (condition) console.log(`  ok    ${label}`)
  else {
    failures += 1
    console.log(`  FAIL  ${label}${detail ? ` — ${detail}` : ''}`)
  }
}

console.log('plugin identity')
check('has a name', typeof name === 'string' && name.length > 0, name)
check('injects tools and systemPrompt',
  Array.isArray(inject) && inject.includes('tools') && inject.includes('systemPrompt'),
  JSON.stringify(inject))

const allTools = [...tools, ...accessTools, ...cursorThemeTools]

console.log('\ntool schemas')
const names = new Set()
for (const tool of allTools) {
  check(`${tool.name} declared once`, !names.has(tool.name))
  names.add(tool.name)
  check(`${tool.name} has a description`, typeof tool.description === 'string' && tool.description.length > 40)
  let schema
  try {
    schema = toJsonSchema(tool.parameters)
  } catch (error) {
    failures += 1
    console.log(`  FAIL  ${tool.name} parameters compile — ${error.message}`)
    continue
  }
  check(`${tool.name} is an object schema`, schema.type === 'object')
  check(`${tool.name} declares properties`, Object.keys(schema.properties).length > 0)
  for (const [key, node] of Object.entries(schema.properties)) {
    if (node.type === undefined && node.oneOf === undefined) {
      failures += 1
      console.log(`  FAIL  ${tool.name}.${key} has no type`)
    }
  }
}

console.log('\nload against a stub context')
const registered = new Map()
const effects = []
const promptSections = []
const ctx = {
  get() { return undefined },
  effect(factory, label) {
    const disposer = factory()
    effects.push({ label, disposer })
    return () => {}
  },
  tools: {
    register(definition) {
      registered.set(definition.name, definition)
      return () => {}
    },
  },
  systemPrompt: {
    section(section) {
      promptSections.push(section)
      return () => {}
    },
  },
}

try {
  await apply(ctx, {})
  check('apply() completed', true)
} catch (error) {
  check('apply() completed', false, error.message)
}

console.log(`\nregistered ${registered.size} tool(s)`)
for (const tool of tools) {
  const definition = registered.get(tool.name)
  check(`${tool.name} registered`, Boolean(definition))
  if (!definition) continue
  check(`${tool.name} has an execute`, typeof definition.execute === 'function')
  check(`${tool.name} has a renderer`, typeof definition.output?.render === 'function')
  check(`${tool.name} has an output schema`, typeof definition.output?.schema === 'object')
}
check('registered count matches declaration', registered.size === allTools.length,
  `${registered.size} vs ${allTools.length}`)
check('guidance section installed', promptSections.some((s) => s.name === 'dsh-computer-use:guidance'))
check('all effects labelled', effects.every((e) => typeof e.label === 'string' && e.label.length > 0))

for (const { label, disposer } of effects) {
  try {
    if (typeof disposer === 'function') await disposer()
  } catch (error) {
    failures += 1
    console.log(`  FAIL  disposing ${label} — ${error.message}`)
  }
}
check('teardown completed', true)

console.log(failures === 0 ? '\nPlugin loads cleanly.' : `\n${failures} check(s) failed.`)
process.exit(failures === 0 ? 0 : 1)
