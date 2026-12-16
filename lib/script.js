/**
 * glint_script: the Code-Act surface for Glint.
 *
 * The atomic tools cost one full model round-trip each, and a script cost one
 * helper round-trip per step (sub-millisecond over a unix socket). A form fill
 * or a paged list that would be a dozen tool calls becomes one short script:
 *
 *     snap 1756 settle=400
 *     click @12
 *     type @4 "hello"
 *     key cmd+s
 *     snap 1756 settle=800
 *
 * The language is deliberately tiny and parsed by hand (no eval, no vm, no
 * Function): a line-oriented statement list with `repeat N { ... }` and
 * `if changed { ... }`, so the model can wait in one call without being given
 * the ability to run arbitrary code inside the host.
 *
 * Every statement is still an ordinary protocol call: scope, approval tier, the
 * activity badge, live token verification and the secure-input guard are all
 * enforced by the helper exactly as they are for the atomic tools. The user may
 * be working in the same windows at the same time — shared control is the
 * baseline, so user activity is reported (`user_active`) but never fails a
 * step. The script adds only orchestration and two rules of its own: stop at
 * the first failed step, and release any key it held on the way out.
 */
import { helperMissingMessage } from './resolve-helper.js'

export const DEFAULT_MAX_STEPS = 80
export const HARD_MAX_STEPS = 200
export const DEFAULT_TIMEOUT_MS = 60_000
export const HARD_TIMEOUT_MS = 300_000
const WAIT_MAX_MS = 10_000
const REPEAT_MAX = 50
const BLOCK_DEPTH_MAX = 6

export class ScriptSyntaxError extends Error {
  constructor(message, line) {
    super(line ? `line ${line}: ${message}` : message)
    this.name = 'ScriptSyntaxError'
    this.code = 'SCRIPT_SYNTAX'
    this.line = line
  }
}

class ScriptFailure extends Error {
  constructor(code, message, { line, text, hint } = {}) {
    super(message)
    this.name = 'ScriptFailure'
    this.code = code
    this.line = line
    this.text = text
    this.hint = hint
    this.recorded = false
  }
}

class BreakSignal {}

const SIMPLE_COMMANDS = new Set([
  'snap', 'click', 'move', 'type', 'key', 'hold', 'scroll', 'drag', 'press', 'set', 'wait', 'log', 'shot',
])

// ---- tokenizer --------------------------------------------------------------

/**
 * Split a script into tokens. Newlines and `;` are statement separators, `{`
 * and `}` are always their own tokens, `#` starts a comment, and a quoted
 * string inside a word (`query="two words"`) stays part of that word so options
 * with spaces work without special cases in the parser.
 */
function tokenize(code) {
  const tokens = []
  let line = 1
  let i = 0
  const n = code.length
  const pushSep = () => {
    if (tokens.length > 0 && tokens[tokens.length - 1].type !== 'sep') tokens.push({ type: 'sep', line })
  }

  // Reads a double-quoted string starting at `i` (which points at the opening
  // quote) and returns its unescaped value. Advances `i` past the closing quote.
  const readQuoted = (startLine) => {
    i += 1 // opening quote
    let value = ''
    let closed = false
    while (i < n) {
      const c = code[i]
      if (c === '\\') {
        const next = code[i + 1]
        if (next === undefined) break
        i += 2
        if (next === 'n') value += '\n'
        else if (next === 't') value += '\t'
        else if (next === 'r') value += '\r'
        else if (next === '"') value += '"'
        else if (next === '\\') value += '\\'
        else value += next
        if (next === '\n') line += 1
        continue
      }
      if (c === '"') {
        closed = true
        i += 1
        break
      }
      if (c === '\n') line += 1
      value += c
      i += 1
    }
    if (!closed) throw new ScriptSyntaxError('unterminated string', startLine)
    return value
  }

  while (i < n) {
    const ch = code[i]
    if (ch === '\n') {
      line += 1
      pushSep()
      i += 1
      continue
    }
    if (ch === ' ' || ch === '\t' || ch === '\r') {
      i += 1
      continue
    }
    if (ch === ';') {
      pushSep()
      i += 1
      continue
    }
    if (ch === '#') {
      while (i < n && code[i] !== '\n') i += 1
      continue
    }
    if (ch === '{' || ch === '}') {
      tokens.push({ type: ch === '{' ? 'lbrace' : 'rbrace', line })
      i += 1
      continue
    }
    if (ch === '"') {
      const startLine = line
      const value = readQuoted(startLine)
      tokens.push({ type: 'string', value, line: startLine })
      continue
    }
    const startLine = line
    let value = ''
    while (i < n) {
      const c = code[i]
      if (c === ' ' || c === '\t' || c === '\r' || c === '\n' || c === ';' || c === '{' || c === '}' || c === '#') break
      if (c === '"') {
        value += readQuoted(line)
        continue
      }
      value += c
      i += 1
    }
    tokens.push({ type: 'word', value, line: startLine })
  }
  return tokens
}

// ---- parser -----------------------------------------------------------------

export function parseScript(code) {
  const source = String(code ?? '')
  const tokens = tokenize(source)
  let pos = 0
  const peek = (offset = 0) => tokens[pos + offset]
  const skipSeps = () => {
    while (peek()?.type === 'sep') pos += 1
  }

  function parseBlock(closing, depth, inLoop) {
    if (depth > BLOCK_DEPTH_MAX) {
      throw new ScriptSyntaxError('blocks are nested too deeply', peek()?.line)
    }
    const body = []
    for (;;) {
      skipSeps()
      const tok = peek()
      if (!tok) {
        if (closing) {
          throw new ScriptSyntaxError('unexpected end of script: missing "}"', tokens[tokens.length - 1]?.line ?? 1)
        }
        break
      }
      if (tok.type === 'rbrace') {
        if (!closing) throw new ScriptSyntaxError('unexpected "}"', tok.line)
        pos += 1
        break
      }
      if (tok.type === 'lbrace') throw new ScriptSyntaxError('unexpected "{"', tok.line)
      if (tok.type !== 'word') {
        throw new ScriptSyntaxError('expected a command, found a string', tok.line)
      }
      const command = tok.value.toLowerCase()
      const line = tok.line
      pos += 1

      if (command === 'repeat') {
        const countTok = peek()
        if (!countTok || countTok.type !== 'word' || !/^\d+$/u.test(countTok.value)) {
          throw new ScriptSyntaxError('repeat needs a count, e.g. repeat 5 { ... }', line)
        }
        const count = Number(countTok.value)
        if (count < 1 || count > REPEAT_MAX) {
          throw new ScriptSyntaxError(`repeat count must be 1-${REPEAT_MAX}`, line)
        }
        pos += 1
        skipSeps()
        if (peek()?.type !== 'lbrace') {
          throw new ScriptSyntaxError('repeat needs a "{" block after the count', line)
        }
        pos += 1
        const inner = parseBlock(true, depth + 1, true)
        body.push({ type: 'repeat', command, line, count, body: inner })
        continue
      }

      if (command === 'if') {
        const condTok = peek()
        const cond = condTok?.type === 'word' ? condTok.value.toLowerCase() : ''
        if (cond !== 'changed' && cond !== 'unchanged') {
          throw new ScriptSyntaxError('if needs "changed" or "unchanged"', line)
        }
        pos += 1
        skipSeps()
        if (peek()?.type !== 'lbrace') throw new ScriptSyntaxError('if needs a "{" block', line)
        pos += 1
        const thenBody = parseBlock(true, depth + 1, inLoop)
        let elseBody = null
        const save = pos
        skipSeps()
        const maybeElse = peek()
        if (maybeElse?.type === 'word' && maybeElse.value.toLowerCase() === 'else') {
          pos += 1
          skipSeps()
          if (peek()?.type !== 'lbrace') {
            throw new ScriptSyntaxError('else needs a "{" block', maybeElse.line)
          }
          pos += 1
          elseBody = parseBlock(true, depth + 1, inLoop)
        } else {
          pos = save
        }
        body.push({ type: 'if', command, line, cond, thenBody, elseBody })
        continue
      }

      if (command === 'break') {
        if (!inLoop) throw new ScriptSyntaxError('break is only valid inside repeat', line)
        const extra = peek()
        if (extra && extra.type !== 'sep' && extra.type !== 'rbrace') {
          throw new ScriptSyntaxError('break takes no arguments', line)
        }
        body.push({ type: 'break', command, line })
        continue
      }

      if (!SIMPLE_COMMANDS.has(command)) {
        throw new ScriptSyntaxError(`unknown command "${tok.value}"`, line)
      }
      const argTokens = []
      for (;;) {
        const next = peek()
        if (!next || next.type === 'sep' || next.type === 'rbrace') break
        if (next.type === 'lbrace') {
          throw new ScriptSyntaxError(`unexpected "{" after ${command}`, next.line)
        }
        argTokens.push(next)
        pos += 1
      }
      body.push(buildStatement(command, argTokens, line))
    }
    return body
  }

  return parseBlock(false, 0, false)
}

function buildStatement(command, tokens, line) {
  if (command === 'log') {
    if (tokens.length === 0) throw new ScriptSyntaxError('log needs text', line)
    return { type: 'simple', command, line, text: tokens.map((token) => token.value).join(' ') }
  }
  const { positional, options } = splitArgs(tokens)

  const takeOption = (aliases, label) => {
    for (const key of aliases) {
      if (Object.hasOwn(options, key)) {
        const entry = options[key]
        delete options[key]
        return entry
      }
    }
    if (label === undefined) return undefined
    return undefined
  }

  const finishOptions = () => {
    const remaining = Object.keys(options)
    if (remaining.length > 0) {
      throw new ScriptSyntaxError(`unknown option "${remaining[0]}" for ${command}`, options[remaining[0]].line ?? line)
    }
  }

  const intFrom = (entry, name, { min = -Infinity, max = Infinity } = {}) => {
    if (!/^-?\d+$/u.test(entry.value)) {
      throw new ScriptSyntaxError(`${name} must be an integer, got "${entry.value}"`, entry.line ?? line)
    }
    const value = Number(entry.value)
    if (value < min || value > max) {
      throw new ScriptSyntaxError(`${name} must be between ${min} and ${max}`, entry.line ?? line)
    }
    return value
  }

  const boolFrom = (entry, name) => {
    const lowered = entry.value.toLowerCase()
    if (['true', '1', 'yes'].includes(lowered)) return true
    if (['false', '0', 'no'].includes(lowered)) return false
    throw new ScriptSyntaxError(`${name} must be true or false`, entry.line ?? line)
  }

  const numberFrom = (entry, name) => {
    if (!/^-?\d+(?:\.\d+)?$/u.test(entry.value)) {
      throw new ScriptSyntaxError(`${name} must be a number, got "${entry.value}"`, entry.line ?? line)
    }
    return Number(entry.value)
  }

  const modifiersFrom = (entry, name) => {
    if (!entry) return undefined
    const list = entry.value.split(/[,+]/u).map((part) => part.trim()).filter(Boolean)
    if (list.length === 0) throw new ScriptSyntaxError(`${name} must name at least one modifier`, entry.line ?? line)
    return list
  }

  const expectNoPositional = (max = 0, min = 0) => {
    if (positional.length > max) {
      throw new ScriptSyntaxError(`unexpected argument "${positional[max].value}"`, positional[max].line ?? line)
    }
    if (positional.length < min) {
      throw new ScriptSyntaxError(`${command} needs more arguments`, line)
    }
  }

  switch (command) {
    case 'snap': {
      let window
      let positionalIndex = 0
      if (positional.length > 0) {
        const first = positional[0]
        if (first.type !== 'word' || !/^\d+$/u.test(first.value)) {
          throw new ScriptSyntaxError('snap takes an optional numeric window_id', line)
        }
        window = Number(first.value)
        positionalIndex = 1
      }
      const windowOpt = takeOption(['window_id', 'window'])
      if (windowOpt !== undefined) window = intFrom(windowOpt, 'window_id', { min: 1 })
      if (positional.length > positionalIndex) {
        throw new ScriptSyntaxError(`unexpected argument "${positional[positionalIndex].value}"`, positional[positionalIndex].line ?? line)
      }
      const settle = takeOption(['settle', 'settle_ms'])
      const max = takeOption(['max', 'max_elements'])
      const depth = takeOption(['depth', 'max_depth'])
      const query = takeOption(['query'])
      const full = takeOption(['full'])
      finishOptions()
      return {
        type: 'simple',
        command,
        line,
        window,
        settle_ms: settle ? intFrom(settle, 'settle', { min: 0, max: 5000 }) : undefined,
        max_elements: max ? intFrom(max, 'max', { min: 1, max: 2000 }) : undefined,
        max_depth: depth ? intFrom(depth, 'depth', { min: 1, max: 100 }) : undefined,
        query: query ? query.value : undefined,
        full: full ? boolFrom(full, 'full') : false,
      }
    }

    case 'click': {
      expectNoPositional(1, 1)
      const target = parseTarget(positional[0], line)
      const button = takeOption(['button'])
      let buttonValue
      if (button) {
        buttonValue = button.value.toLowerCase()
        if (!['left', 'right', 'middle'].includes(buttonValue)) {
          throw new ScriptSyntaxError('button must be left, right or middle', button.line ?? line)
        }
      }
      const count = takeOption(['count'])
      const mods = modifiersFrom(takeOption(['mods', 'modifiers']), 'mods')
      const animate = takeOption(['animate'])
      const dur = takeOption(['dur', 'duration', 'duration_ms', 'move_duration_ms'])
      finishOptions()
      return {
        type: 'simple',
        command,
        line,
        target,
        button: buttonValue,
        count: count ? intFrom(count, 'count', { min: 1, max: 3 }) : undefined,
        modifiers: mods,
        animate: animate ? boolFrom(animate, 'animate') : undefined,
        move_duration_ms: dur ? intFrom(dur, 'dur', { min: 0, max: 5000 }) : undefined,
      }
    }

    case 'move': {
      expectNoPositional(1, 1)
      const target = parseTarget(positional[0], line)
      const dur = takeOption(['dur', 'duration_ms', 'move_duration_ms'])
      finishOptions()
      return {
        type: 'simple', command, line, target,
        move_duration_ms: dur ? intFrom(dur, 'dur', { min: 0, max: 5000 }) : undefined,
      }
    }

    case 'type': {
      if (positional.length === 0) throw new ScriptSyntaxError('type needs text, e.g. type "hello"', line)
      let target
      let text
      if (positional[0].type === 'string') {
        text = positional[0].value
        if (positional.length > 1) {
          throw new ScriptSyntaxError(`unexpected argument "${positional[1].value}"`, positional[1].line ?? line)
        }
      } else {
        target = parseTarget(positional[0], line)
        if (positional.length < 2 || positional[1].type !== 'string') {
          throw new ScriptSyntaxError('type after a target needs a quoted string', line)
        }
        text = positional[1].value
        if (positional.length > 2) {
          throw new ScriptSyntaxError(`unexpected argument "${positional[2].value}"`, positional[2].line ?? line)
        }
      }
      const x = takeOption(['x'])
      const y = takeOption(['y'])
      const interval = takeOption(['interval', 'interval_ms'])
      finishOptions()
      return {
        type: 'simple', command, line, target, text,
        x: x ? numberFrom(x, 'x') : undefined,
        y: y ? numberFrom(y, 'y') : undefined,
        interval_ms: interval ? intFrom(interval, 'interval', { min: 0, max: 1000 }) : undefined,
      }
    }

    case 'key': {
      expectNoPositional(1, 1)
      const chord = positional[0].value
      if (!chord) throw new ScriptSyntaxError('key needs a chord, e.g. key cmd+s', line)
      const times = takeOption(['times', 'repeats', 'repeat'])
      const mods = modifiersFrom(takeOption(['mods', 'modifiers']), 'mods')
      finishOptions()
      const fullChord = mods ? `${mods.join('+')}+${chord}` : chord
      return {
        type: 'simple', command, line, chord: fullChord,
        times: times ? intFrom(times, 'times', { min: 1, max: 50 }) : 1,
      }
    }

    case 'hold': {
      expectNoPositional(1, 1)
      const key = positional[0].value
      if (!key) throw new ScriptSyntaxError('hold needs a key name', line)
      const down = takeOption(['down'])
      finishOptions()
      return {
        type: 'simple', command, line, key,
        down: down ? boolFrom(down, 'down') : true,
      }
    }

    case 'scroll': {
      let direction
      let positionalIndex = 0
      if (positional.length > 0) {
        const word = positional[0].value.toLowerCase()
        if (!['up', 'down', 'left', 'right'].includes(word)) {
          throw new ScriptSyntaxError('scroll direction must be up, down, left or right', line)
        }
        direction = word
        positionalIndex = 1
      }
      if (positional.length > positionalIndex) {
        throw new ScriptSyntaxError(`unexpected argument "${positional[positionalIndex].value}"`, line)
      }
      const amount = takeOption(['amount'])
      const dx = takeOption(['dx'])
      const dy = takeOption(['dy'])
      const at = takeOption(['at'])
      finishOptions()
      if (!direction && !dx && !dy) {
        throw new ScriptSyntaxError('scroll needs a direction or dx/dy', line)
      }
      let atTarget
      if (at) atTarget = parseTarget({ type: 'word', value: at.value, line: at.line }, line)
      return {
        type: 'simple', command, line, direction, at: atTarget,
        amount: amount ? intFrom(amount, 'amount', { min: 1, max: 100 }) : undefined,
        dx: dx ? intFrom(dx, 'dx', { min: -100, max: 100 }) : undefined,
        dy: dy ? intFrom(dy, 'dy', { min: -100, max: 100 }) : undefined,
      }
    }

    case 'drag': {
      expectNoPositional(2, 2)
      const from = parseTarget(positional[0], line)
      const to = parseTarget(positional[1], line)
      const dur = takeOption(['dur', 'duration', 'duration_ms'])
      const mods = modifiersFrom(takeOption(['mods', 'modifiers']), 'mods')
      const relative = takeOption(['relative'])
      const windowPoints = takeOption(['window_points'])
      finishOptions()
      return {
        type: 'simple', command, line, from, to,
        duration_ms: dur ? intFrom(dur, 'dur', { min: 60, max: 10_000 }) : undefined,
        modifiers: mods,
        relative: relative ? boolFrom(relative, 'relative') : false,
        window_points: windowPoints ? boolFrom(windowPoints, 'window_points') : false,
      }
    }

    case 'press': {
      expectNoPositional(1, 1)
      const target = parseTarget(positional[0], line)
      if (target.kind === 'point') {
        throw new ScriptSyntaxError('press needs an element token or @N, not a point', line)
      }
      const action = takeOption(['action'])
      finishOptions()
      return {
        type: 'simple', command, line, target,
        action: action ? action.value : 'AXPress',
      }
    }

    case 'set': {
      expectNoPositional(2, 2)
      const target = parseTarget(positional[0], line)
      if (target.kind === 'point') {
        throw new ScriptSyntaxError('set needs an element token or @N, not a point', line)
      }
      return {
        type: 'simple', command, line, target,
        value: positional[1].value,
      }
    }

    case 'wait': {
      expectNoPositional(1, 1)
      if (positional[0].type !== 'word' || !/^\d+$/u.test(positional[0].value)) {
        throw new ScriptSyntaxError('wait needs milliseconds, e.g. wait 500', line)
      }
      const ms = Number(positional[0].value)
      if (ms > WAIT_MAX_MS) {
        throw new ScriptSyntaxError(`wait is capped at ${WAIT_MAX_MS}ms; use a snap with settle= instead`, line)
      }
      return { type: 'simple', command, line, ms }
    }

    case 'log': {
      if (positional.length === 0) throw new ScriptSyntaxError('log needs text', line)
      const text = positional.map((token) => token.value).join(' ')
      return { type: 'simple', command, line, text }
    }

    case 'shot': {
      // Budgeted screenshot: no image bytes in the script result (the transcript
      // is text), just the window's size and the hash-free fact that it was
      // saved, so a broken render can be noticed inside a long script.
      expectNoPositional(0)
      const max = takeOption(['max', 'max_dimension'])
      const path = takeOption(['path'])
      finishOptions()
      return {
        type: 'simple', command, line,
        max_dimension: max ? intFrom(max, 'max', { min: 32, max: 4000 }) : undefined,
        path: path ? path.value : undefined,
      }
    }

    default:
      throw new ScriptSyntaxError(`unknown command "${command}"`, line)
  }
}

function splitArgs(tokens) {
  const positional = []
  const options = {}
  for (const token of tokens) {
    if (token.type === 'word') {
      const eq = token.value.indexOf('=')
      if (eq > 0 && !token.value.startsWith('@')) {
        const key = token.value.slice(0, eq).toLowerCase()
        const value = token.value.slice(eq + 1)
        if (!value) throw new ScriptSyntaxError(`option "${key}" needs a value`, token.line)
        options[key] = { value, line: token.line }
        continue
      }
    }
    positional.push(token)
  }
  return { positional, options }
}

function parseTarget(token, line) {
  if (!token || token.type === 'string') {
    throw new ScriptSyntaxError('expected a target: @N, a token like s000012:3, or pixels x,y', line)
  }
  const raw = token.value
  if (/^@\d+$/u.test(raw)) return { kind: 'index', index: Number(raw.slice(1)), raw }
  if (/^[A-Za-z][A-Za-z0-9_]*:\d+$/u.test(raw)) return { kind: 'token', token: raw, raw }
  const point = raw.match(/^(-?\d+(?:\.\d+)?),(-?\d+(?:\.\d+)?)$/u)
  if (point) return { kind: 'point', x: Number(point[1]), y: Number(point[2]), raw }
  throw new ScriptSyntaxError(
    `invalid target "${raw}" (use @N, a token like s000012:3, or pixels x,y)`,
    token.line ?? line,
  )
}

// ---- executor ---------------------------------------------------------------

function clampInt(value, fallback, min, max) {
  const number = Number(value)
  if (!Number.isFinite(number)) return fallback
  return Math.max(min, Math.min(max, Math.trunc(number)))
}

function hintForError(error) {
  switch (error?.code) {
    case 'HELPER_MISSING': return helperMissingMessage()
    case 'PERMISSION_REQUIRED': return 'Call glint_permissions with request:true to open the macOS prompts.'
    case 'NOT_FOUND': return 'Call glint_list_windows and glint_snapshot again — ids and tokens do not survive window or snapshot changes.'
    case 'STALE_TOKEN': return 'Run snap again and use the new @index values; the window rebuilt its tree.'
    case 'SECURE_INPUT_ACTIVE': return 'A password field has secure input focus; do not type; ask the user.'
    case 'APP_NOT_AUTHORIZED': return 'The user declined or has not granted access; stop and ask the user, do not retry.'
    case 'OUT_OF_SCOPE': return 'The window is outside the active glint_scope; widen or clear it with glint_scope first.'
    default: return undefined
  }
}

function toFailure(error, ctx) {
  if (error instanceof ScriptFailure) {
    if (error.hint === undefined) error.hint = hintForError(error)
    return error
  }
  if (error && typeof error.code === 'string') {
    // A HelperError (or an error shaped like one): keep its stable code.
    return new ScriptFailure(error.code, error.message ?? String(error), { hint: hintForError(error) })
  }
  if (error?.name === 'AbortError') {
    return new ScriptFailure('ABORTED', 'call aborted')
  }
  return new ScriptFailure('SCRIPT_ERROR', error?.message ?? String(error))
}

function sleep(ms, signal) {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      reject(new ScriptFailure('ABORTED', 'call aborted'))
      return
    }
    const timer = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort)
      resolve()
    }, ms)
    const onAbort = () => {
      clearTimeout(timer)
      reject(new ScriptFailure('ABORTED', 'call aborted'))
    }
    signal?.addEventListener('abort', onAbort, { once: true })
  })
}

export async function runScript({
  code, window_id, max_steps, timeout_ms, call, signal, shot_dir,
} = {}) {
  const started = Date.now()
  let program
  try {
    program = parseScript(code)
  } catch (error) {
    if (error instanceof ScriptSyntaxError) {
      return {
        ok: false,
        steps: [],
        error: {
          code: 'SCRIPT_SYNTAX',
          message: error.message,
          hint: 'Fix the script syntax and call glint_script again. Nothing was executed.',
        },
        elapsed_ms: Date.now() - started,
      }
    }
    throw error
  }

  const ctx = {
    call,
    signal,
    windowId: Number.isInteger(window_id) ? window_id : undefined,
    lastSnap: null,
    steps: [],
    maxSteps: clampInt(max_steps, DEFAULT_MAX_STEPS, 1, HARD_MAX_STEPS),
    deadline: started + clampInt(timeout_ms, DEFAULT_TIMEOUT_MS, 1000, HARD_TIMEOUT_MS),
    held: [],
    released: [],
    shotDir: shot_dir,
    lines: String(code ?? '').split(/\r?\n/u),
  }

  let failure
  try {
    await executeBlock(program, ctx)
  } catch (error) {
    failure = error instanceof BreakSignal
      ? new ScriptFailure('SCRIPT_ERROR', 'break escaped its loop')
      : toFailure(error, ctx)
  }

  // Always release what the script held, including after a failed step, so no
  // modifier or key stays down on the target when the script ends.
  if (ctx.held.length > 0) {
    const stillHeld = ctx.held.splice(0)
    for (const item of stillHeld) {
      try {
        await ctx.call('hold_key', { window_id: item.window_id, key: item.key, down: false })
        ctx.released.push(item.key)
      } catch {
        // Best effort: the helper may already be gone or have released it.
      }
    }
  }

  const steps = ctx.steps
  if (failure) {
    if (!failure.recorded) {
      const n = steps.length + 1
      const text = (ctx.lines[(failure.line ?? 1) - 1] ?? '').trim()
      const step = {
        n,
        line: failure.line,
        text,
        ok: false,
        error: { code: failure.code, message: failure.message },
      }
      steps.push(step)
      failure.step = n
      failure.recorded = true
    }
  }

  const result = {
    ok: !failure,
    steps,
    elapsed_ms: Date.now() - started,
  }
  if (failure) {
    result.failed_step = failure.step ?? steps.length
    result.error = {
      code: failure.code,
      message: failure.message,
    }
    if (failure.hint) result.error.hint = failure.hint
  }
  if (ctx.lastSnap) {
    result.snapshot = {
      window_id: ctx.lastSnap.window_id,
      snapshot_id: ctx.lastSnap.snapshot_id,
      element_count: ctx.lastSnap.element_count,
      changed: ctx.lastSnap.changed,
      truncated: ctx.lastSnap.truncated,
      tree_is_diff: ctx.lastSnap.tree_is_diff,
      tree_markdown: ctx.lastSnap.tree_markdown,
    }
  }
  if (ctx.released.length > 0) result.released_keys = ctx.released
  return result
}

async function executeBlock(statements, ctx) {
  for (const stmt of statements) {
    if (stmt.type === 'break') throw new BreakSignal()

    if (stmt.type === 'repeat') {
      for (let i = 0; i < stmt.count; i += 1) {
        try {
          await executeBlock(stmt.body, ctx)
        } catch (error) {
          if (error instanceof BreakSignal) break
          throw error
        }
      }
      continue
    }

    if (stmt.type === 'if') {
      if (ctx.lastSnap === null) {
        throw new ScriptFailure('SCRIPT_ERROR', 'if needs a snap before it: "changed" compares against the previous read', {
          line: stmt.line,
          hint: 'Add a snap statement before the if block.',
        })
      }
      const changed = ctx.lastSnap.changed === true
      const branch = stmt.cond === 'changed' ? (changed ? stmt.thenBody : stmt.elseBody) : (changed ? stmt.elseBody : stmt.thenBody)
      if (branch) await executeBlock(branch, ctx)
      continue
    }

    try {
      await executeSimple(stmt, ctx)
    } catch (error) {
      // `perform` records its own step; this catches failures that happen
      // before it (a missing window, @N with no prior snap) so they still get
      // a line number and a step entry in the transcript.
      const failure = toFailure(error, ctx)
      if (!failure.recorded) {
        failure.line = stmt.line
        failure.text = (ctx.lines[stmt.line - 1] ?? '').trim()
        failure.step = ctx.steps.length + 1
        failure.recorded = true
        ctx.steps.push({
          n: failure.step, line: stmt.line, text: failure.text,
          ok: false, error: { code: failure.code, message: failure.message },
        })
      }
      throw failure
    }
  }
}

function requireWindow(ctx, command) {
  const windowId = ctx.lastSnap?.window_id ?? ctx.windowId
  if (!Number.isInteger(windowId)) {
    throw new ScriptFailure('SCRIPT_ERROR', `${command} has no window: pass window_id to glint_script or snap a window first`)
  }
  return windowId
}

function resolveToken(target, ctx) {
  if (target.kind === 'index') {
    if (!ctx.lastSnap) {
      throw new ScriptFailure('SCRIPT_ERROR', `${target.raw} needs a snap first; @N refers to the latest snapshot taken in this script`)
    }
    return `${ctx.lastSnap.snapshot_id}:${target.index}`
  }
  if (target.kind === 'token') return target.token
  throw new ScriptFailure('SCRIPT_ERROR', `${target.raw} is a point; this command needs an element token or @N`)
}

/** Build the element_token / x,y params for a target, prefixed for drag. */
function targetParams(target, ctx, prefix = '') {
  if (target.kind === 'index' || target.kind === 'token') {
    return { [`${prefix}element_token`]: resolveToken(target, ctx) }
  }
  return { [`${prefix}x`]: target.x, [`${prefix}y`]: target.y }
}

async function perform(ctx, stmt, fn) {
  const n = ctx.steps.length + 1
  const text = (ctx.lines[stmt.line - 1] ?? stmt.command ?? '').trim()
  if (ctx.steps.length >= ctx.maxSteps) {
    throw new ScriptFailure('SCRIPT_LIMIT', `step limit reached (${ctx.maxSteps}); split the script or raise max_steps`, { line: stmt.line, text })
  }
  if (Date.now() > ctx.deadline) {
    throw new ScriptFailure('SCRIPT_TIMEOUT', 'script ran past its timeout; split the work or raise timeout_ms', { line: stmt.line, text })
  }
  if (ctx.signal?.aborted) {
    throw new ScriptFailure('ABORTED', 'call aborted', { line: stmt.line, text })
  }
  try {
    const summary = await fn()
    ctx.steps.push({ n, line: stmt.line, text, ok: true, summary: String(summary ?? 'ok') })
  } catch (error) {
    const failure = toFailure(error, ctx)
    failure.line = stmt.line
    failure.text = text
    failure.step = n
    failure.recorded = true
    ctx.steps.push({
      n,
      line: stmt.line,
      text,
      ok: false,
      error: { code: failure.code, message: failure.message },
    })
    throw failure
  }
}

function clip(text, limit) {
  const flat = String(text ?? '').replace(/\s+/gu, ' ').trim()
  return flat.length > limit ? `${flat.slice(0, limit)}…` : flat
}

async function executeSimple(stmt, ctx) {
  switch (stmt.command) {
    case 'snap': {
      const windowId = stmt.window ?? ctx.lastSnap?.window_id ?? ctx.windowId
      if (!Number.isInteger(windowId)) {
        throw new ScriptFailure('SCRIPT_ERROR', 'snap needs a window: pass window_id to glint_script or write e.g. snap 1756', { line: stmt.line, text: clip(ctx.lines[stmt.line - 1], 120) })
      }
      return perform(ctx, stmt, async () => {
        const params = { window_id: windowId, tree_format: 'markdown' }
        if (stmt.settle_ms !== undefined) params.settle_ms = stmt.settle_ms
        if (stmt.max_elements !== undefined) params.max_elements = stmt.max_elements
        if (stmt.max_depth !== undefined) params.max_depth = stmt.max_depth
        if (stmt.query !== undefined) params.query = stmt.query
        if (stmt.full) params.since_previous = false
        const r = await ctx.call('snapshot', params)
        const tree = typeof r.tree_markdown === 'string' ? r.tree_markdown : ''
        const changed = r.changed !== undefined
          ? r.changed === true
          : !tree.includes('(no changes since the previous snapshot)')
        ctx.lastSnap = {
          window_id: windowId,
          snapshot_id: r.snapshot_id,
          element_count: r.element_count,
          truncated: r.truncated === true,
          tree_is_diff: r.tree_is_diff === true,
          changed,
          tree_markdown: tree,
        }
        const flags = [changed ? 'changed' : 'unchanged']
        if (r.tree_is_diff) flags.push('diff')
        if (r.truncated) flags.push('truncated')
        // Shared control: the user may be working in this window right now.
        // Reported, never acted on by failing a step.
        if (r.user_active === true) flags.push('user active')
        return `${r.snapshot_id} ${r.element_count} element(s), ${flags.join(', ')}`
      })
    }

    case 'click': {
      const windowId = requireWindow(ctx, 'click')
      return perform(ctx, stmt, async () => {
        const params = { window_id: windowId, ...targetParams(stmt.target, ctx) }
        if (stmt.button !== undefined) params.button = stmt.button
        if (stmt.count !== undefined) params.count = stmt.count
        if (stmt.modifiers !== undefined) params.modifiers = stmt.modifiers
        if (stmt.animate !== undefined) params.animate = stmt.animate
        if (stmt.move_duration_ms !== undefined) params.move_duration_ms = stmt.move_duration_ms
        const r = await ctx.call('click', params)
        const where = r.target ?? `${Math.round(r.target_global?.x ?? 0)},${Math.round(r.target_global?.y ?? 0)}`
        const extra = [
          r.button && r.button !== 'left' ? `(${r.button})` : '',
          stmt.count && stmt.count > 1 ? `x${stmt.count}` : '',
        ].filter(Boolean).join(' ')
        return clip(`clicked ${where}${extra ? ` ${extra}` : ''} via ${r.delivered_via ?? 'input'}`, 200)
      })
    }

    case 'move': {
      const windowId = requireWindow(ctx, 'move')
      return perform(ctx, stmt, async () => {
        const params = { window_id: windowId, ...targetParams(stmt.target, ctx) }
        if (stmt.move_duration_ms !== undefined) params.move_duration_ms = stmt.move_duration_ms
        const r = await ctx.call('mouse_move', params)
        return clip(`moved to ${r.target ?? r.target_global?.x + ',' + r.target_global?.y}`, 200)
      })
    }

    case 'type': {
      const windowId = requireWindow(ctx, 'type')
      return perform(ctx, stmt, async () => {
        const params = { window_id: windowId, text: stmt.text }
        if (stmt.target) {
          if (stmt.target.kind === 'point') {
            params.x = stmt.target.x
            params.y = stmt.target.y
          } else {
            params.element_token = resolveToken(stmt.target, ctx)
          }
        }
        if (stmt.x !== undefined) params.x = stmt.x
        if (stmt.y !== undefined) params.y = stmt.y
        if (stmt.interval_ms !== undefined) params.interval_ms = stmt.interval_ms
        const r = await ctx.call('type_text', params)
        return `${r.characters} char(s) via ${r.delivered_via ?? 'input'}`
      })
    }

    case 'key': {
      const windowId = requireWindow(ctx, 'key')
      return perform(ctx, stmt, async () => {
        let last
        for (let i = 0; i < stmt.times; i += 1) {
          last = await ctx.call('press_key', { window_id: windowId, key: stmt.chord })
        }
        return `pressed ${stmt.chord}${stmt.times > 1 ? ` x${stmt.times}` : ''} via ${last?.delivered_via ?? 'input'}`
      })
    }

    case 'hold': {
      const windowId = requireWindow(ctx, 'hold')
      return perform(ctx, stmt, async () => {
        await ctx.call('hold_key', { window_id: windowId, key: stmt.key, down: stmt.down })
        if (stmt.down) {
          ctx.held.push({ window_id: windowId, key: stmt.key })
        } else {
          const index = ctx.held.findIndex((item) =>
            item.window_id === windowId && item.key.toLowerCase() === stmt.key.toLowerCase())
          if (index >= 0) ctx.held.splice(index, 1)
        }
        return `${stmt.down ? 'held' : 'released'} ${stmt.key}`
      })
    }

    case 'scroll': {
      const windowId = requireWindow(ctx, 'scroll')
      return perform(ctx, stmt, async () => {
        const params = { window_id: windowId }
        if (stmt.direction) params.direction = stmt.direction
        if (stmt.amount !== undefined) params.amount = stmt.amount
        if (stmt.dx !== undefined) params.dx = stmt.dx
        if (stmt.dy !== undefined) params.dy = stmt.dy
        if (stmt.at) Object.assign(params, targetParams(stmt.at, ctx))
        const r = await ctx.call('scroll', params)
        return `scrolled dx=${r.dx} dy=${r.dy}`
      })
    }

    case 'drag': {
      const windowId = requireWindow(ctx, 'drag')
      return perform(ctx, stmt, async () => {
        const params = { window_id: windowId }
        Object.assign(params, targetParams(stmt.from, ctx, 'from_'))
        Object.assign(params, targetParams(stmt.to, ctx, 'to_'))
        if (stmt.relative) params.relative = true
        if (stmt.window_points) params.window_points = true
        if (stmt.duration_ms !== undefined) params.duration_ms = stmt.duration_ms
        if (stmt.modifiers !== undefined) params.modifiers = stmt.modifiers
        await ctx.call('drag', params)
        return `dragged ${stmt.from.raw} -> ${stmt.to.raw}`
      })
    }

    case 'press': {
      return perform(ctx, stmt, async () => {
        const token = resolveToken(stmt.target, ctx)
        const params = { element_token: token, action: stmt.action }
        const windowId = ctx.lastSnap?.window_id ?? ctx.windowId
        if (Number.isInteger(windowId)) params.window_id = windowId
        const r = await ctx.call('perform_action', params)
        return `${r.action ?? stmt.action} on ${r.element_token ?? token}${r.role ? ` (${r.role})` : ''}`
      })
    }

    case 'set': {
      return perform(ctx, stmt, async () => {
        const token = resolveToken(stmt.target, ctx)
        await ctx.call('set_value', { element_token: token, value: stmt.value })
        return `set ${token} = "${clip(stmt.value, 60)}"`
      })
    }

    case 'wait': {
      return perform(ctx, stmt, async () => {
        await sleep(stmt.ms, ctx.signal)
        return `waited ${stmt.ms}ms`
      })
    }

    case 'log': {
      return perform(ctx, stmt, async () => clip(stmt.text, 200))
    }

    case 'shot': {
      // A screenshot inside a script is saved to disk and summarized: the
      // transcript is text, so embedding a PNG would not reach the model as an
      // image. The model can call glint_screenshot afterwards for the visual.
      const windowId = requireWindow(ctx, 'shot')
      return perform(ctx, stmt, async () => {
        const params = { window_id: windowId }
        if (stmt.max_dimension !== undefined) params.max_dimension = stmt.max_dimension
        const r = await ctx.call('screenshot', params)
        const bytes = Buffer.from(r.data ?? '', 'base64')
        const name = `glint-script-${windowId}-${Date.now()}.png`
        const dir = ctx.shotDir ?? '/tmp'
        const file = stmt.path ?? `${dir}/${name}`
        const { mkdir, writeFile } = await import('node:fs/promises')
        await mkdir(dir, { recursive: true })
        await writeFile(file, bytes)
        return `saved ${r.pixel_width}x${r.pixel_height} png (${bytes.length} bytes) to ${file}`
      })
    }

    default:
      throw new ScriptFailure('SCRIPT_ERROR', `unknown command "${stmt.command}"`, { line: stmt.line })
  }
}

// ---- transcript -------------------------------------------------------------

/** Render a glint_script result as the compact text the model reads. */
export function renderScriptTranscript(result) {
  if (!result || typeof result !== 'object') return 'glint_script returned nothing'
  const lines = []
  const steps = Array.isArray(result.steps) ? result.steps : []
  const elapsed = result.elapsed_ms ?? 0
  if (result.ok) {
    lines.push(`glint_script ok — ${steps.length} step(s) in ${elapsed}ms`)
  } else {
    lines.push(`glint_script FAILED at step ${result.failed_step ?? '?'} — ${steps.length} step(s) in ${elapsed}ms: ${result.error?.code ?? 'ERROR'}`)
  }
  for (const step of steps) {
    const text = clip(step.text, 120)
    if (step.ok) {
      lines.push(`${step.n}. ${text} -> ${clip(step.summary ?? 'ok', 200)}`)
    } else {
      lines.push(`${step.n}. ${text} -> FAILED [${step.error?.code ?? 'ERROR'}] ${clip(step.error?.message ?? '', 400)}`)
    }
  }
  if (!result.ok && result.error) {
    if (steps.length === 0) {
      lines.push(`error [${result.error.code}]: ${result.error.message}`)
    }
    if (result.error.hint) lines.push(`hint: ${result.error.hint}`)
  }
  if (Array.isArray(result.released_keys) && result.released_keys.length > 0) {
    lines.push(`released held key(s): ${result.released_keys.join(', ')}`)
  }
  if (result.snapshot?.tree_markdown) {
    lines.push('')
    lines.push(`--- last snapshot in the script (window ${result.snapshot.window_id}) ---`)
    let tree = result.snapshot.tree_markdown
    if (tree.length > 14_000) {
      tree = `${tree.slice(0, 14_000)}\n… (tree cut here; call glint_snapshot for the rest)`
    }
    lines.push(tree)
  }
  return lines.join('\n')
}
