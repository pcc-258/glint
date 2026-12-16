#!/usr/bin/env node
/**
 * End-to-end demonstration of background computer use.
 *
 * Opens a *fresh temporary* text document in TextEdit in the background, types
 * a sentence into it through the tool layer, reads the result back out of the
 * accessibility tree, clicks, screenshots, and closes the document without
 * saving. Throughout, the real pointer is never moved and the foreground app
 * keeps focus.
 *
 * Safety: the demo never touches an existing TextEdit document. It creates its
 * own temp directory + file, opens that file by absolute path, and only ever
 * operates the window whose title matches its own unique filename. (An earlier
 * version launched TextEdit and took the first sizeable window it found; when
 * TextEdit already had a document open, that window was an existing user file
 * and the demo typed into it.)
 *
 *   node scripts/demo.mjs
 */
import { spawnSync } from 'node:child_process'
import { mkdtempSync, writeFileSync, rmSync, existsSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { HelperClient } from '../lib/helper-client.js'
import { resolveHelperPath } from '../lib/resolve-helper.js'

const MARKER = `dsh-computer-use demo ${new Date().toISOString()}`
const client = new HelperClient({ helperPath: resolveHelperPath() })
const workDir = mkdtempSync(join(tmpdir(), 'glint-demo-'))
const docName = `glint-demo-${process.pid}-${Date.now()}.txt`
const docPath = join(workDir, docName)
const INITIAL = 'Glint demo document\n'

const log = (label, detail = '') => console.log(`  ${label}${detail ? ` — ${detail}` : ''}`)

/** Compact hex digest so the output can show "same document" without printing it. */
function fingerprint(text) {
  let hash = 2166136261
  for (const char of String(text)) {
    hash ^= char.codePointAt(0)
    hash = Math.imul(hash, 16777619)
  }
  return (hash >>> 0).toString(16).padStart(8, '0')
}

let launchedPid
let window
let closedCleanly = false

try {
  console.log('1. permissions')
  const permissions = await client.call('permissions')
  if (!permissions.accessibility || !permissions.screen_recording) {
    console.error('   Need both Accessibility and Screen Recording. Run: npm run permissions -- --restart')
    process.exit(1)
  }
  log('accessibility + screen recording granted')
  if (permissions.session_locked === true) {
    console.log('   The session is locked; capture and accessibility are unavailable. Unlock and retry.')
    process.exit(0)
  }

  console.log('\n2. open a private temp document in TextEdit, in the background')
  writeFileSync(docPath, INITIAL, 'utf8')
  // `open -g -a` takes an app name/path, not a bundle id; /System/Applications
  // is where TextEdit lives (it was moved there in macOS 10.15).
  const appPath = existsSync('/System/Applications/TextEdit.app')
    ? '/System/Applications/TextEdit.app'
    : '/Applications/TextEdit.app'
  const open = spawnSync('/usr/bin/open', ['-g', '-a', appPath, docPath], { encoding: 'utf8' })
  if (open.status !== 0) throw new Error(`could not open the temp document: ${open.stderr.trim()}`)
  log('opened', docPath)

  // Find the pid that owns our window. TextEdit may already be running with
  // other documents; our window is identified by its exact unique title.
  for (let attempt = 0; attempt < 30 && !window; attempt += 1) {
    const all = await client.call('list_windows', { query: docName })
    window = all.windows.find((w) => w.title === docName && w.bounds.width > 200 && w.bounds.height > 100)
    if (!window) await new Promise((resolve) => setTimeout(resolve, 200))
  }
  if (!window) throw new Error('TextEdit did not open the private demo document')
  launchedPid = window.pid
  log('document window', `id ${window.window_id}, pid ${launchedPid}, ${Math.round(window.bounds.width)}x${Math.round(window.bounds.height)}`)

  console.log('\n3. observe before acting')
  const before = await client.call('snapshot', { window_id: window.window_id, max_elements: 60 })
  log('accessibility tree', `${before.element_count} nodes`)
  for (const line of before.tree_markdown.split('\n').slice(5, 9)) console.log(`     ${line}`)

  console.log('\n4. find the text area')
  const textQuery = await client.call('snapshot', {
    window_id: window.window_id,
    query: 'text',
    max_elements: 200,
    tree_format: 'elements',
  })
  const textArea = (textQuery.elements ?? []).find(
    (e) => e.role === 'AXTextArea' || e.role === 'AXTextField',
  )
  if (!textArea) throw new Error('no text area in the demo document')
  // Refuse to type unless the text area holds exactly what we wrote: this is
  // the guard that makes "wrong window" impossible to act on silently.
  if (String(textArea.value ?? '').trim() !== INITIAL.trim()) {
    throw new Error(`the text area does not hold the demo document's initial text (fingerprint ${fingerprint(textArea.value)})`)
  }
  log('text area', `${textArea.element_token} ${textArea.role}, fingerprint ${fingerprint(textArea.value)}`)

  console.log('\n5. type through the tool layer (no real mouse, no real keyboard)')
  const typed = await client.call('type_text', {
    window_id: window.window_id,
    element_token: textArea.element_token,
    text: MARKER,
  })
  log('input delivered', typed.delivered_via)
  await new Promise((resolve) => setTimeout(resolve, 400))

  console.log('\n6. verify by re-reading the tree, not by trusting the action')
  const after = await client.call('snapshot', {
    window_id: window.window_id,
    query: 'dsh-computer-use',
    max_elements: 200,
    tree_format: 'elements',
  })
  const found = (after.elements ?? []).find((e) => String(e.value ?? '').includes('dsh-computer-use'))
  if (found) {
    // The value is the whole document, not just the typed marker: both the
    // original line and the marker must be present.
    const text = String(found.value)
    const hasInitial = text.includes(INITIAL.trim())
    log('text is in the document', `${MARKER} present, original line still present=${hasInitial} (len ${text.length}, fingerprint ${fingerprint(text)})`)
    if (!hasInitial) {
      console.log('   the original line disappeared; the insertion did not behave like typing')
      process.exitCode = 1
    }
  } else {
    console.log('   the text did not appear in the tree; the app may not expose its text')
    process.exitCode = 1
  }

  console.log('\n7. click inside the window at a pixel coordinate')
  const move = await client.call('click', {
    window_id: window.window_id,
    relative: true,
    x: 500,
    y: 400,
  })
  log('background click', `delivered via ${move.delivered_via}, real cursor untouched=${move.real_cursor_untouched}`)

  console.log('\n8. screenshot, proving capture works on a background window')
  const shot = await client.call('screenshot', { window_id: window.window_id, max_dimension: 800 })
  log('captured', `${shot.pixel_width}x${shot.pixel_height} px`)

  console.log('\n9. close the demo document without saving')
  // Note: the temp file must still exist while TextEdit prompts; deleting it
  // first makes TextEdit show a save-failure alert whose buttons differ.
  // The window's own close button is pressed through AXPress rather than a
  // synthesized cmd+w: a background process does not always treat the posted
  // shortcut as "close the front window", while the AX button is unambiguous.
  const treeBeforeClose = await client.call('snapshot', {
    window_id: window.window_id,
    max_elements: 200,
    tree_format: 'elements',
    since_previous: false,
  }).catch(() => ({ elements: [] }))
  const closeButton = (treeBeforeClose.elements ?? []).find(
    (e) => e.role === 'AXButton' && (e.subrole === 'AXCloseButton' || /close|关闭/iu.test(String(e.label))),
  )
  if (closeButton) {
    await client.call('perform_action', { element_token: closeButton.element_token, action: 'AXPress' }).catch(() => {})
  } else {
    await client.call('press_key', { window_id: window.window_id, key: 'cmd+w' })
  }
  await new Promise((resolve) => setTimeout(resolve, 600))
  // TextEdit shows its "save changes?" prompt as an AXSheet *inside* the same
  // AXWindow tree, not as a separate top-level window. Walk the tree for a
  // discard button and press it via AXPress. Only the window we opened is used.
  const tryDiscard = async () => {
    const tree = await client.call('snapshot', {
      window_id: window.window_id,
      max_elements: 200,
      tree_format: 'elements',
      since_previous: false,
    }).catch(() => ({ elements: [] }))
    // Standard macOS save prompt buttons: "Delete" (TextEdit 13+) / "Don't Save"
    // in English, "删除" / "不保存" / "放弃" in Chinese. Only match an exact
    // button label, never "Cancel" / "Save".
    const discard = (tree.elements ?? []).find(
      (e) => e.role === 'AXButton'
        && /^(delete|don't save|discard|放弃|不保存|删除)$/iu.test(String(e.label).trim()),
    )
    if (!discard) return false
    await client.call('perform_action', { element_token: discard.element_token, action: 'AXPress' })
    log('discarded the unsaved temp document via AXPress', discard.label)
    return true
  }
  let closed = false
  for (let attempt = 0; attempt < 6 && !closed; attempt += 1) {
    await tryDiscard()
    await new Promise((resolve) => setTimeout(resolve, 400))
    const stateNow = await client.call('list_windows', { pid: launchedPid })
    closed = !stateNow.windows.some((w) => w.window_id === window.window_id)
  }
  closedCleanly = closed
  if (closed) {
    log('demo window is closed')
  } else {
    const leftoverTree = await client.call('snapshot', {
      window_id: window.window_id,
      max_elements: 200,
      tree_format: 'elements',
      since_previous: false,
    }).catch(() => ({ elements: [] }))
    const buttons = (leftoverTree.elements ?? [])
      .filter((e) => e.role === 'AXButton')
      .map((e) => JSON.stringify(e.label))
    console.log(`  note: the demo document window is still open; buttons in the window: ${buttons.join(', ')}`)
    console.log('  (the file is in a temp folder; close it manually if it stays)')
  }
} catch (error) {
  console.error(`\nERROR [${error.code ?? 'UNKNOWN'}] ${error.message}`)
  process.exitCode = 1
} finally {
  // Remove the temp document only when the demo window is confirmed closed.
  // Deleting the file while TextEdit still has the document open makes it pop
  // an "the file no longer exists" autosave alert (and a lingering window),
  // so a failed close leaves the temp folder for the user to clean instead.
  if (closedCleanly && existsSync(workDir)) {
    rmSync(workDir, { recursive: true, force: true })
  }
  await client.close().catch(() => {})
}
