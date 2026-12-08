#!/usr/bin/env node
/**
 * End-to-end demonstration of background computer use.
 *
 * Opens TextEdit in the background, types a sentence into it through the tool
 * layer, reads the result back out of the accessibility tree, and saves the file
 * with a keyboard shortcut. Throughout, the real pointer is never moved and the
 * foreground app keeps focus.
 *
 *   node scripts/demo.mjs
 */
import { HelperClient } from '../lib/helper-client.js'
import { resolveHelperPath } from '../lib/resolve-helper.js'

const MARKER = `dsh-computer-use demo ${new Date().toISOString()}`
const client = new HelperClient({ helperPath: resolveHelperPath() })

const log = (label, detail = '') => console.log(`  ${label}${detail ? ` — ${detail}` : ''}`)

try {
  console.log('1. permissions')
  const permissions = await client.call('permissions')
  if (!permissions.accessibility || !permissions.screen_recording) {
    console.error('   Need both Accessibility and Screen Recording. Run: npm run permissions -- --restart')
    process.exit(1)
  }
  log('accessibility + screen recording granted')

  console.log('\n2. launch TextEdit in the background')
  const launch = await client.call('launch_app', { app: 'com.apple.TextEdit', activate: false })
  log(`launched ${launch.name}`, `pid ${launch.pid}, activated=${launch.activated}`)
  if (launch.activated) console.warn('   warning: the app came to the foreground, which the demo tries to avoid')

  // A freshly launched document app often has no window at all, and any existing
  // document would be modified by the shortcut at the end, so always ask for a
  // brand-new window. Key events can be posted to a process with no windows.
  await client.call('press_key', { pid: launch.pid, key: 'cmd+n' }).catch(async () => {
    // Fall back to the accessibility route when the app needs a window first.
    const appWindow = (await client.call('list_windows', { pid: launch.pid })).windows
      .find((w) => w.bounds.width > 300)
    if (appWindow) await client.call('press_key', { window_id: appWindow.window_id, key: 'cmd+n' })
  })
  log('requested a new document with cmd+n')
  await new Promise((resolve) => setTimeout(resolve, 800))

  // Find the document window; launching may report windows before they settle.
  let window
  for (let attempt = 0; attempt < 20; attempt += 1) {
    const { windows } = await client.call('list_windows', { pid: launch.pid })
    window = windows.find((w) => w.bounds.width > 300 && w.bounds.height > 200)
    if (window) break
    await new Promise((resolve) => setTimeout(resolve, 250))
  }
  if (!window) throw new Error('TextEdit did not publish a usable window')
  log('document window', `id ${window.window_id}, ${Math.round(window.bounds.width)}x${Math.round(window.bounds.height)}`)

  console.log('\n3. observe before acting')
  const before = await client.call('snapshot', { window_id: window.window_id, max_elements: 60 })
  log('accessibility tree', `${before.element_count} nodes`)
  for (const line of before.tree_markdown.split('\n').slice(3, 8)) console.log(`     ${line}`)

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
  if (!textArea) throw new Error('no text area in the TextEdit window')
  log('text area', `${textArea.element_token} ${textArea.role}`)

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
    log('text is in the document', String(found.value).slice(0, 60))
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

  console.log('\n9. close the document without saving')
  await client.call('press_key', { window_id: window.window_id, key: 'cmd+w' })
  await new Promise((resolve) => setTimeout(resolve, 500))
  const discard = await client.call('list_windows', { pid: launch.pid })
  const sheet = discard.windows.find((w) => w.bounds.width < 600 && w.bounds.height < 400)
  if (sheet) {
    const sheetTree = await client.call('snapshot', {
      window_id: sheet.window_id,
      query: 'delete',
      max_elements: 80,
      tree_format: 'elements',
    })
    const discardButton = (sheetTree.elements ?? []).find(
      (e) => e.role === 'AXButton' && /delete|don't save|删除|不保存/iu.test(String(e.label)),
    )
    if (discardButton) {
      await client.call('perform_action', {
        element_token: discardButton.element_token,
        action: 'AXPress',
        window_id: sheet.window_id,
      })
      log('discarded the unsaved document via AXPress')
    } else {
      log('save sheet appeared but no discard button matched')
    }
  } else {
    log('window closed without a save prompt')
  }
} catch (error) {
  console.error(`\nERROR [${error.code ?? 'UNKNOWN'}] ${error.message}`)
  process.exitCode = 1
} finally {
  await client.close()
}
