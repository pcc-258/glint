#!/usr/bin/env node
/**
 * Validate every tool's declared JSON Schema without booting DSH.
 *
 * CI runs this on a clean macOS machine that has no DSH installation and no
 * desktop session, so it must not touch the helper, the window server, or any
 * accessibility API. It checks only what can be checked statically:
 *
 *   - every tool compiles to a supported JSON Schema
 *   - every property has a type or a oneOf
 *   - no duplicate tool names
 *   - the tool count matches what the docs claim
 *
 *   node scripts/check-schemas.mjs
 */
import { tools } from '../lib/tool-schemas.js'
import { accessTools } from '../lib/scope-schemas.js'
import { cursorThemeTools } from '../lib/cursor-schemas.js'
import { toJsonSchema } from '../lib/schema-adapter.js'

const all = [...tools, ...accessTools, ...cursorThemeTools]
const DOCUMENTED_COUNT = 25

let failures = 0
function check(label, ok, detail) {
  if (ok) console.log(`  ok    ${label}`)
  else {
    failures += 1
    console.log(`  FAIL  ${label}${detail ? ` — ${detail}` : ''}`)
  }
}

console.log(`validating ${all.length} tool schemas`)

const names = new Set()
for (const tool of all) {
  check(`${tool.name} is unique`, !names.has(tool.name))
  names.add(tool.name)

  check(`${tool.name} uses the glint_ prefix`, tool.name.startsWith('glint_'), tool.name)
  check(`${tool.name} has a real description`,
    typeof tool.description === 'string' && tool.description.length > 40,
    `${tool.description?.length ?? 0} chars`)

  let schema
  try {
    schema = toJsonSchema(tool.parameters)
  } catch (error) {
    check(`${tool.name} parameters compile`, false, error.message)
    continue
  }
  check(`${tool.name} compiles to an object schema`, schema.type === 'object')

  const propertyCount = Object.keys(schema.properties ?? {}).length
  check(`${tool.name} declares parameters`, propertyCount > 0)

  let untyped = []
  for (const [key, node] of Object.entries(schema.properties ?? {})) {
    if (node.type === undefined && node.oneOf === undefined) untyped.push(key)
    if (node.enum !== undefined && !Array.isArray(node.enum)) untyped.push(`${key}.enum`)
  }
  check(`${tool.name} has no untyped properties`, untyped.length === 0, untyped.join(', '))

  for (const required of schema.required ?? []) {
    check(`${tool.name}.${required} is required and declared`,
      Object.hasOwn(schema.properties ?? {}, required))
  }
}

check(`tool count matches the documented ${DOCUMENTED_COUNT}`, all.length === DOCUMENTED_COUNT,
  `found ${all.length}`)

console.log(failures === 0 ? '\nAll schemas valid.' : `\n${failures} check(s) failed.`)
process.exit(failures === 0 ? 0 : 1)
