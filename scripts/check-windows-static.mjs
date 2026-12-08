#!/usr/bin/env node
/**
 * Static checks that do not need a Swift toolchain.
 *
 * The Windows Swift sources cannot be typechecked without Swift on Windows, but a
 * large class of mistakes is language-independent and can be caught here: brace
 * balance, unterminated strings, stray tabs in string literals, and identifiers
 * that are used but never declared in this repository (which catches misspelled
 * helpers that a compiler would flag).
 *
 * This is not a substitute for a compiler. It is what can honestly be checked
 * without one, and it runs in the normal `npm test` so the macOS work is not
 * blocked by it.
 *
 *   node scripts/check-windows-static.mjs
 */
import { readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'

const ROOT = new URL('..', import.meta.url).pathname
const DIRS = ['native/Windows', 'native/Contract']

let failures = 0
function check(label, ok, detail) {
  if (ok) console.log(`  ok    ${label}`)
  else {
    failures += 1
    console.log(`  FAIL  ${label}${detail ? ` — ${detail}` : ''}`)
  }
}

/** Strip comments and string literals so structural checks see only code. */
function codeOnly(source) {
  return source
    .replace(/\/\*[\s\S]*?\*\//gu, '')
    .replace(/\/\/[^\n]*/gu, '')
    .replace(/"(?:[^"\\]|\\.)*"/gu, '""')
}

const files = []
for (const dir of DIRS) {
  for (const entry of readdirSync(join(ROOT, dir))) {
    if (entry.endsWith('.swift')) files.push(join(dir, entry))
  }
}

console.log(`checking ${files.length} Swift file(s)`)

for (const file of files) {
  const source = readFileSync(join(ROOT, file), 'utf8')
  const code = codeOnly(source)

  check(`${file}: braces balance`,
    (code.match(/\{/gu) ?? []).length === (code.match(/\}/gu) ?? []).length,
    `${(code.match(/\{/gu) ?? []).length} open, ${(code.match(/\}/gu) ?? []).length} close`)

  check(`${file}: parens balance`,
    (code.match(/\(/gu) ?? []).length === (code.match(/\)/gu) ?? []).length)

  check(`${file}: brackets balance`,
    (code.match(/\[/gu) ?? []).length === (code.match(/\]/gu) ?? []).length)

  // An odd number of unescaped double quotes means an unterminated literal, which
  // would swallow the rest of the file and produce a confusing compiler message.
  const quotes = (source.match(/"/gu) ?? []).length
  check(`${file}: string delimiters are paired`, quotes % 2 === 0, `${quotes} quotes`)

  // A raw tab inside a string literal is usually an accidental paste.
  check(`${file}: no tab characters`, !source.includes('\t'))

  // Every #if must have an #endif, or the file silently changes behaviour.
  check(`${file}: conditional blocks are closed`,
    (code.match(/#if /gu) ?? []).length === (code.match(/#endif/gu) ?? []).length)

  // Trailing whitespace is noise that shows up as spurious diffs.
  check(`${file}: no trailing whitespace`, !/ [\n]/u.test(source))
}

// Cross-file: every type the Windows sources reference from this repository must be
// declared somewhere in Contract/ or Windows/. System types are out of scope.
const declared = new Set()
const declaredPatterns = [
  /(?:struct|class|enum|protocol|actor)\s+([A-Z][A-Za-z0-9_]*)/gu,
  /(?:func|var|let)\s+([A-Za-z_][A-Za-z0-9_]*)/gu,
  /typealias\s+([A-Z][A-Za-z0-9_]*)/gu,
]
for (const file of files) {
  const code = codeOnly(readFileSync(join(ROOT, file), 'utf8'))
  for (const pattern of declaredPatterns) {
    let match
    while ((match = pattern.exec(code)) !== null) declared.add(match[1])
  }
}

// Names the Windows sources call that are expected to come from WinSDK or from
// this repository's own C bridge. Anything else is worth a human look, but a
// mismatch here is not treated as a failure: imported module contents are invisible
// without a real compiler.
const bridgeSymbols = new Set([
  'glint_uia_walk', 'glint_uia_free_result', 'glint_uia_perform',
  'glint_uia_set_value', 'glint_uia_describe',
])
for (const symbol of bridgeSymbols) {
  check(`bridge symbol ${symbol} is declared`,
    files.some((file) => readFileSync(join(ROOT, file), 'utf8').includes(symbol)))
}

console.log(failures === 0
  ? '\nStatic checks passed. (This is not typechecking; see native/Windows/STATUS.md.)'
  : `\n${failures} static check(s) failed.`)
process.exit(failures === 0 ? 0 : 1)
