#!/usr/bin/env node
/**
 * Exercise the registered tool definitions the way the DSH executor does:
 * validate arguments against the compiled schema, call `execute`, and run the
 * output renderer. This proves the tool surface works end to end minus the
 * model, which is the only part that needs a live DSH turn.
 *
 *   node scripts/check-tools.mjs             read-only tools
 *   node scripts/check-tools.mjs --mutating  also drive real input
 */
import { apply } from '../index.js'

const mutating = process.argv.includes('--mutating')
const registered = new Map()
const effects = []

const ctx = {
  get() { return undefined },
  effect(factory, label) {
    const disposer = factory()
    effects.push({ label, disposer })
    return () => {}
  },
  tools: { register(definition) { registered.set(definition.name, definition); return () => {} } },
  systemPrompt: { section() { return () => {} } },
}

let failures = 0
function check(label, condition, detail) {
  if (condition) console.log(`  ok    ${label}`)
  else {
    failures += 1
    console.log(`  FAIL  ${label}${detail ? ` — ${detail}` : ''}`)
  }
}

/** Minimal JSON Schema check for the subset the plugin declares. */
function validate(schema, value) {
  if (schema.type === 'object') {
    if (value === null || typeof value !== 'object' || Array.isArray(value)) return 'not an object'
    for (const key of schema.required ?? []) {
      if (value[key] === undefined) return `missing required "${key}"`
    }
    for (const [key, node] of Object.entries(schema.properties ?? {})) {
      if (value[key] === undefined) continue
      if (node.type === 'string' && typeof value[key] !== 'string') return `${key} must be a string`
      if (node.type === 'number' && typeof value[key] !== 'number') return `${key} must be a number`
      if (node.type === 'integer' && !Number.isInteger(value[key])) return `${key} must be an integer`
      if (node.type === 'boolean' && typeof value[key] !== 'boolean') return `${key} must be a boolean`
      if (node.type === 'array' && !Array.isArray(value[key])) return `${key} must be an array`
      if (node.enum && !node.enum.includes(value[key])) return `${key} is not one of ${node.enum}`
    }
  }
  return undefined
}

const exec = { signal: new AbortController().signal, callId: 'test' }

async function run(name, args) {
  const definition = registered.get(name)
  if (!definition) throw new Error(`tool ${name} is not registered`)
  const violation = validate(definition.parameters, args)
  if (violation) throw new Error(`arguments rejected: ${violation}`)
  const value = await definition.execute(args, exec)
  const content = definition.output.render(args, value)
  return { value, content }
}

try {
  await apply(ctx, {})
  console.log(`registered ${registered.size} tools\n`)

  console.log('platform status')
  const permissions = await run('glint_permissions', {})
  check('permissions responds', typeof permissions.value.accessibility === 'boolean')
  check('reports helper pid', Number.isInteger(permissions.value.helper_pid))
  const accessibility = permissions.value.accessibility
  const screenRecording = permissions.value.screen_recording
  console.log(`  accessibility=${accessibility} screen_recording=${screenRecording}`)

  // Grant access explicitly. The approval dialog is only presented when the helper can
  // become frontmost; when it cannot, the helper refuses on purpose rather than
  // recording a grant nobody chose - so a test cannot rely on the prompt. A refusal is
  // also remembered as a denial, and a denial deliberately outranks even the machine
  // grant, so the state is cleared first.
  console.log('\naccess')
  await run('glint_access', { action: 'revoke', level: 'all' })
  const granted = await run('glint_access', { action: 'grant', level: 'machine' })
  check('machine tier can be granted without a dialog', granted.value.machine === true,
    `machine=${granted.value.machine}`)

  console.log('\napps')
  const apps = await run('glint_list_apps', { running_only: true })
  check('apps listed', apps.value.count > 0, `count=${apps.value.count}`)
  check('renders as text', apps.content[0]?.type === 'text')
  check('exactly one app is flagged frontmost',
    apps.value.apps.filter((a) => a.frontmost === true).length === 1,
    apps.value.apps.filter((a) => a.frontmost === true).map((a) => a.name).join(','))

  console.log('\nwindows')
  const windows = await run('glint_list_windows', {})
  check('windows listed', windows.value.count > 0, `count=${windows.value.count}`)
  // Prefer a titled window: some large surfaces (overlays, splash screens) expose an
  // empty accessibility tree, and picking one would make the snapshot check fail
  // for a reason that has nothing to do with the code under test.
  const usable = windows.value.windows
    .filter((w) => w.bounds.width > 400 && w.bounds.height > 300)
    .sort((a, b) => {
      const titled = (b.title ? 1 : 0) - (a.title ? 1 : 0)
      if (titled !== 0) return titled
      return (b.bounds.width * b.bounds.height) - (a.bounds.width * a.bounds.height)
    })
  check('found a window to operate', usable.length > 0)
  const target = usable[0]

  if (!target) throw new Error('no target window')
  console.log(`\noperating window ${target.window_id} (${target.owner})\n`)

  console.log('snapshot')
  const snapshot = await run('glint_snapshot', { window_id: target.window_id, max_elements: 100 })
  check('snapshot returned', typeof snapshot.value.snapshot_id === 'string')
  check('renders markup', snapshot.content[0]?.text?.includes('snapshot_id='))

  if (accessibility) {
    // A locked screen hides every window from accessibility, which is correct
    // behaviour, not a bug. Report it as a skip rather than a failure so a run
    // while the Mac is asleep does not look like a regression.
    if (permissions.value.session_locked === true) {
      console.log('  skip  accessibility tree: the session is locked, so macOS hides every window')
    } else {
    // A large window can legitimately expose an empty tree (a web view before it
    // paints, a splash surface). Rather than fail on that, look for any window with
    // a readable tree and assert on that one: the property under test is "the reader
    // works", not "this particular window has content".
    let populated = snapshot.value.element_count
    let which = target.window_id
    for (const candidate of usable.slice(1, 6)) {
      if (populated > 0) break
      const probe = await run('glint_snapshot', { window_id: candidate.window_id, max_elements: 100 })
      if (probe.value.element_count > 0) {
        populated = probe.value.element_count
        which = candidate.window_id
      }
    }
    check('accessibility reader returns elements from some window', populated > 0,
      populated > 0 ? `window ${which}: ${populated}` : 'every candidate window was empty')
    }
  }

  console.log('\nscreenshot')
  if (!screenRecording) {
    console.log('  skipped: Screen Recording not granted')
  } else if (permissions.value.session_locked === true) {
    // ScreenCaptureKit refuses to start a stream while the session is locked, which
    // is the system protecting the login window. Skipped for the same reason the
    // accessibility check is: a run with the Mac asleep is not a regression.
    console.log('  skip  capture: the session is locked, so ScreenCaptureKit will not start a stream')
  } else {
    const shot = await run('glint_screenshot', { window_id: target.window_id, max_dimension: 1200 })
    check('metadata block rendered', shot.content.some((block) => block.type === 'text'))
    const hasImage = shot.content.some((block) => block.type === 'image')
    // Without an attachment store an image cannot enter model content, so the
    // tool writes a file and reports its path instead.
    if (hasImage) check('image block rendered', true)
    else {
      check('falls back to a file path without an attachment store',
        typeof shot.value.file === 'string' && shot.value.file.endsWith('.png'), shot.value.file)
    }
    check('reports the window\'s own pixel scale', typeof shot.value.scale === 'number' && shot.value.scale > 0,
      `scale=${shot.value.scale}`)
    // Multi-display: every window must be listed with its own display scale, and a
    // whole-display capture must work by display id.
    check('windows carry their display scale', windows.value.windows.every((w) => typeof w.scale === 'number' && w.scale > 0))
    check('displays are listed', Array.isArray(windows.value.displays) && windows.value.displays.length > 0,
      JSON.stringify(windows.value.displays))
    const display = windows.value.displays.find((d) => d.main) ?? windows.value.displays[0]
    if (display) {
      const displayShot = await run('glint_screenshot', { display_id: display.display_id, max_dimension: 800 })
      check('display capture works by display_id', typeof displayShot.value.pixel_width === 'number'
        && displayShot.value.pixel_width > 1 && displayShot.value.display_id === display.display_id,
        `${displayShot.value.pixel_width}x${displayShot.value.pixel_height}`)
    }
  }

  if (mutating) {
    console.log('\nmutating input')
    const move = await run('glint_mouse_move', { window_id: target.window_id, relative: true, x: 450, y: 450 })
    check('mouse_move delivered', move.value.method === 'mouse_move')
    check('agent cursor is separate from the real one', move.value.real_cursor_untouched === true)
    if (accessibility) {
      const click = await run('glint_click', { window_id: target.window_id, relative: true, x: 450, y: 450 })
      check('click delivered', click.value.delivered_via === 'CGEventPostToPid')
      const key = await run('glint_press_key', { window_id: target.window_id, key: 'escape' })
      check('key posted', key.value.method === 'press_key')
    } else {
      console.log('  skipped click/key: Accessibility not granted')
    }
  }

  console.log('\nscope enforcement')
  {
    // A token from outside the scoped window must be refused by token-addressed
    // actions and by a whole-display screenshot while the scope is active.
    const other = usable.find((w) => w.window_id !== target.window_id && w.pid !== target.pid)
    if (other && accessibility && permissions.value.session_locked !== true) {
      const probe = await run('glint_snapshot', { window_id: other.window_id, max_elements: 40, tree_format: 'elements' })
      const element = (probe.value.elements ?? []).find((e) => e.element_index > 1 && e.actions?.length)
      await run('glint_scope', { action: 'window', window_id: target.window_id })
      if (element) {
        let blocked = false
        try { await run('glint_perform_action', { element_token: element.element_token, action: element.actions[0] }) }
        catch (error) { blocked = error.code === 'OUT_OF_SCOPE' || /scoped to/u.test(error.message) }
        check('perform_action refuses a token outside the scope', blocked)
      }
      let displayBlocked = false
      try { await run('glint_screenshot', { display_id: windows.value.displays[0].display_id }) }
      catch (error) { displayBlocked = error.code === 'OUT_OF_SCOPE' || /scoped to/u.test(error.message) }
      check('display screenshot refused while scoped', displayBlocked)
      await run('glint_scope', { action: 'clear' })
    } else {
      console.log('  skip  scope enforcement: no second window or accessibility unavailable')
    }
  }

  console.log('\nglint_script')
  {
    const script = await run('glint_script', {
      code: `snap ${target.window_id} settle=0\nlog scripted\nrepeat 2 {\n  snap ${target.window_id}\n}`,
    })
    check('script executes its steps', script.value.ok === true, JSON.stringify(script.value.error))
    check('all four steps ran (snap, log, snap, snap)', script.value.steps.length === 4, `${script.value.steps.length}`)
    check('transcript renders', script.content[0]?.text?.includes('glint_script ok') && script.content[0]?.text?.includes('last snapshot'),
      script.content[0]?.text?.slice(0, 160))
    check('snapshot carried out in the result', script.value.snapshot?.window_id === target.window_id)
    const failed = await run('glint_script', {
      code: 'snap 1\ndefinitely_not_a_command',
    })
    check('syntax errors are reported, not thrown', failed.value.ok === false && failed.value.error?.code === 'SCRIPT_SYNTAX',
      JSON.stringify(failed.value.error))
    check('failed script names the line', failed.value.error?.message?.startsWith('line 2:'), failed.value.error?.message)
  }

  console.log('\nargument validation')
  let rejected = false
  try {
    await run('glint_click', { relative: true, x: 10, y: 10 })
  } catch (error) {
    rejected = /missing required "window_id"/u.test(error.message)
  }
  check('missing window_id is rejected', rejected)

  let badEnum = false
  try {
    await run('glint_click', { window_id: target.window_id, button: 'elbow' })
  } catch (error) {
    badEnum = /not one of/u.test(error.message)
  }
  check('invalid enum is rejected', badEnum)

  let staleToken = false
  try {
    await run('glint_click', { window_id: target.window_id, element_token: 's999999:0' })
  } catch (error) {
    // Input needs Accessibility, which is checked before target resolution, so
    // without the grant the expected failure is the permission gate.
    staleToken = accessibility
      ? /not part of a live snapshot|NOT_FOUND|fresh snapshot/u.test(error.message)
      : /PERMISSION_REQUIRED|Accessibility/u.test(error.message)
  }
  check('unknown element token is rejected', staleToken)
} catch (error) {
  failures += 1
  console.error(`\nERROR ${error.message}`)
} finally {
  for (const { disposer } of effects) {
    try { if (typeof disposer === 'function') await disposer() } catch { /* ignore */ }
  }
}

console.log(failures === 0 ? '\nAll tool checks passed.' : `\n${failures} check(s) failed.`)
process.exit(failures === 0 ? 0 : 1)
