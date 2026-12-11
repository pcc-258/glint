#!/usr/bin/env node
/**
 * End-to-end smoke test against a running helper, using the plugin's own client.
 *
 *   node scripts/smoke.mjs              read-only checks
 *   node scripts/smoke.mjs --input      also click and press a key (needs Accessibility)
 *   node scripts/smoke.mjs --window 123 pin a specific window
 *
 * Exit code 0 means every check that could run without human permission work
 * passed; permission gaps are reported, never failed, because granting them is
 * the user's decision.
 */
import { HelperClient, socketPathFor, processAlive } from '../lib/helper-client.js'
import { resolveHelperPath, helperMissingMessage } from '../lib/resolve-helper.js'

const helperPath = resolveHelperPath()
if (!helperPath) {
  console.error(helperMissingMessage())
  process.exit(1)
}

const argv = process.argv.slice(2)
const pinnedWindow = argv.includes('--window') ? Number(argv[argv.indexOf('--window') + 1]) : undefined
const withInput = argv.includes('--input')

const client = new HelperClient({ helperPath })
let failures = 0
const notes = []

function check(label, condition, detail) {
  if (condition) console.log(`  ok    ${label}`)
  else {
    failures += 1
    console.log(`  FAIL  ${label}${detail ? ` — ${detail}` : ''}`)
  }
}

const section = (title) => console.log(`\n${title}`)

try {
  section('transport')
  console.log(`  helper bundle: ${helperPath.replace(/\/Contents\/MacOS\/[^/]*$/u, '')}`)
  console.log(`  socket:        ${socketPathFor()}`)
  const permissions = await client.call('permissions')
  check('helper is running', processAlive(permissions.helper_pid), `pid ${permissions.helper_pid}`)
  check('helper owns a bundle identity', Boolean(permissions.bundle_id), permissions.bundle_id)
  // The overlay can only draw and a dialog can only be presented once AppKit's run
  // loop is up. A false here means the pointer was never painted and every approval
  // would be refused, so it is worth asserting directly rather than inferring it
  // from whether something appeared on screen.
  check('UI thread is up, so the overlay can draw', permissions.ui_ready !== false,
    `ui_ready=${permissions.ui_ready}`)

  console.log(`  accessibility:    ${permissions.accessibility ? 'granted' : 'MISSING'}`)
  console.log(`  screen recording: ${permissions.screen_recording ? 'granted' : 'MISSING'}`)
  if (!permissions.accessibility) notes.push('Accessibility is missing: run "npm run smoke" again after granting it, or call glint_permissions with request:true inside DSH.')
  if (!permissions.screen_recording) notes.push('Screen Recording is missing: screenshots will fail until it is granted.')

  // Grant access explicitly rather than relying on a dialog. The dialog only appears
  // when the helper can become frontmost; when it cannot, the helper refuses on
  // purpose instead of recording a grant nobody chose. A test that depended on the
  // prompt would therefore fail for the right reason and tell us nothing about the
  // tool surface, so the grant is made through the API that needs no window.
  section('access')
  // Clear first: a previous refusal is recorded as a denial, and a denial deliberately
  // outranks even the machine grant, so a stale refusal from an earlier run would make
  // every following call fail for a reason unrelated to the tool under test.
  await client.call('access_revoke_all')
  const granted = await client.call('access_grant', { level: 'machine' })
  check('machine tier can be granted without a dialog', granted.machine === true,
    `machine=${granted.machine}`)

  // A shutdown that does not actually exit leaves the old process holding the socket.
  // The next launch then finds a socket that accepts and never answers, and every call
  // hangs to its own timeout — a regression that is invisible until you restart, so it
  // gets asserted here rather than left to be discovered.
  section('restart')
  const beforePid = permissions.helper_pid
  await client.call('shutdown').catch(() => {})
  await new Promise((resolve) => setTimeout(resolve, 900))
  const restarted = await client.call('permissions')
  check('a shutdown really stops the helper', restarted.helper_pid !== beforePid,
    `pid ${beforePid} -> ${restarted.helper_pid}`)
  check('and the replacement is answering, not a stale socket', restarted.ui_ready !== false)

  section('apps')
  const apps = await client.call('list_apps', { running_only: true })
  check('running apps listed', apps.count > 0, `count=${apps.count}`)
  console.log(`  ${apps.apps.slice(0, 8).map((a) => a.name).join(', ')}`)

  section('windows')
  const windows = await client.call('list_windows')
  check('windows listed', windows.count > 0, `count=${windows.count}`)
  check('window bounds are top-left points', windows.windows.every((w) => typeof w.bounds.x === 'number'))
  const usable = windows.windows
    .filter((w) => w.bounds.width > 400 && w.bounds.height > 300)
    .sort((a, b) => (b.bounds.width * b.bounds.height) - (a.bounds.width * a.bounds.height))
  for (const w of usable.slice(0, 6)) {
    console.log(`  ${String(w.window_id).padEnd(7)} ${(w.owner || '?').padEnd(18)} ${Math.round(w.bounds.width)}x${Math.round(w.bounds.height)} "${w.title.slice(0, 30)}"`)
  }
  if (usable.length > 0 && !usable[0].title) {
    console.log('  (window titles are empty: that part of the window list needs Screen Recording)')
  }  const target = pinnedWindow
    ? windows.windows.find((w) => w.window_id === pinnedWindow)
    : usable[0]
  if (!target) {
    console.log('\nNo window available for window-scoped checks.')
  } else {
    console.log(`\n--- window ${target.window_id} (${target.owner}) ---`)

    section('screenshot')
    if (!permissions.screen_recording) {
      console.log('  skipped: Screen Recording is not granted')
    } else if (permissions.session_locked === true) {
      // ScreenCaptureKit refuses to start a stream against a locked session, which
      // is the system protecting the login window. Skipped rather than failed, for
      // the same reason as the tree check below.
      console.log('  skip  capture: the session is locked, so ScreenCaptureKit will not start a stream')
    } else {
      const shot = await client.call('screenshot', { window_id: target.window_id })
      const bytes = Buffer.from(shot.data, 'base64')
      check('png payload returned', bytes.length > 1000, `${bytes.length} bytes`)
      check('png magic bytes', bytes.subarray(1, 4).toString() === 'PNG')
      check('reports pixel dimensions', shot.pixel_width > 1 && shot.pixel_height > 1,
        `${shot.pixel_width}x${shot.pixel_height}`)
      console.log(`  ${shot.pixel_width}x${shot.pixel_height} px at scale ${shot.scale}`)

      section('zoom')
      const zoom = await client.call('zoom', {
        window_id: target.window_id,
        x1: shot.pixel_width * 0.3, y1: shot.pixel_height * 0.3,
        x2: shot.pixel_width * 0.6, y2: shot.pixel_height * 0.6,
      })
      check('crop is smaller than source', zoom.pixel_width < shot.pixel_width)
    }

    section('snapshot')
    const snapshot = await client.call('snapshot', { window_id: target.window_id, max_elements: 150 })
    check('snapshot id returned', typeof snapshot.snapshot_id === 'string', snapshot.snapshot_id)
    check('markdown tree rendered', snapshot.tree_markdown.includes('snapshot_id='))
    console.log(`  ${snapshot.element_count} elements, truncated=${snapshot.truncated}`)
    if (!permissions.accessibility) {
      check('tree is empty without Accessibility (expected)', snapshot.element_count === 0)
    } else if (permissions.session_locked === true) {
      // A locked screen hides every window from accessibility. That is correct
      // behaviour, so a run while the Mac is asleep must not look like a regression.
      console.log('  skip  tree: the session is locked, so macOS hides every window')
    } else {
      check('tree has elements', snapshot.element_count > 0, `${snapshot.element_count}`)
      for (const line of snapshot.tree_markdown.split('\n').slice(3, 10)) console.log(`    ${line}`)
    }

    section('agent cursor')
    const before = await client.call('cursor_state')
    // A helper that is merely running is not operating anything, so the glyph starts
    // hidden. Showing one with no action behind it reads as a bug, and it was: a panel
    // appeared in a corner on every launch. Visibility is turned on by an action.
    check('cursor is hidden before any action', before.enabled === false,
      `enabled=${before.enabled}`)
    // Assert the cursor LANDED where asked, not that it moved: repeating a smoke
    // run against the same window legitimately leaves it in place.
    const requested = await client.call('mouse_move', {
      window_id: target.window_id, relative: true, x: 420, y: 380, move_duration_ms: 0,
    })
    const after = await client.call('cursor_state')
    check('an action turns the pointer on', after.enabled === true, `enabled=${after.enabled}`)
    const expected = requested.target_global
    const landed = Math.abs(after.position.x - expected.x) < 1 && Math.abs(after.position.y - expected.y) < 1
    check('cursor landed on the requested point', landed,
      `wanted ${expected.x.toFixed(1)},${expected.y.toFixed(1)} got ${after.position.x.toFixed(1)},${after.position.y.toFixed(1)}`)

    if (withInput) {
      section('input')
      if (!permissions.accessibility) {
        console.log('  skipped: Accessibility is not granted')
      } else {
        const click = await client.call('click', { window_id: target.window_id, relative: true, x: 420, y: 380 })
        check('click delivered to the target pid', click.delivered_via === 'CGEventPostToPid')
        check('reports the real cursor untouched', click.real_cursor_untouched === true)
        const key = await client.call('press_key', { window_id: target.window_id, key: 'escape' })
        check('key posted', key.method === 'press_key')
      }
    }
  }
} catch (error) {
  failures += 1
  console.error(`\nERROR [${error.code ?? 'UNKNOWN'}] ${error.message}`)
} finally {
  await client.close()
}

if (notes.length > 0) {
  console.log('\nNotes:')
  for (const note of notes) console.log(`  - ${note}`)
}
console.log(failures === 0 ? '\nAll runnable checks passed.' : `\n${failures} check(s) failed.`)
process.exit(failures === 0 ? 0 : 1)
