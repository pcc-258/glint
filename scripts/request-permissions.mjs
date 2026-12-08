#!/usr/bin/env node
/**
 * One-time macOS permission setup for Glint.
 *
 * Grants are keyed to (bundle id + signing identity + install path), so the only
 * thing this needs to do is:
 *   1. make sure the installed app is the one macOS will launch,
 *   2. make the system prompt appear,
 *   3. restart the helper so the grants are read fresh.
 *
 * Run with --restart after flipping the switches in System Settings.
 */
import { HelperClient } from '../lib/helper-client.js'
import { resolveHelperPath, helperMissingMessage, helperIsInstalled, INSTALLED_APP } from '../lib/resolve-helper.js'

const helperPath = resolveHelperPath()
if (!helperPath) {
  console.error(helperMissingMessage())
  process.exit(1)
}

if (!helperIsInstalled()) {
  console.warn('Warning: using a development copy of the helper.')
  console.warn(`Grants are stable only for the installed app at ${INSTALLED_APP}.`)
  console.warn('Run "npm run build:native" to install it.\n')
}

const client = new HelperClient({ helperPath })
try {
  const before = await client.call('permissions')
  console.log(`helper: ${before.helper_path}`)
  console.log(`  accessibility:    ${before.accessibility ? 'granted' : 'missing'}`)
  console.log(`  screen recording: ${before.screen_recording ? 'granted' : 'missing'}`)

  if (process.argv.includes('--restart')) {
    console.log('\nRestarting the helper so macOS re-reads the grants...')
    const after = await client.restart()
    console.log(`  accessibility:    ${after.accessibility ? 'granted' : 'missing'}`)
    console.log(`  screen recording: ${after.screen_recording ? 'granted' : 'missing'}`)
    if (after.accessibility && after.screen_recording) {
      console.log('\nBoth grants are live. This is the last time you will need to do this.')
      console.log('Verify with: npm run smoke')
      process.exit(0)
    }
    console.log('\nStill missing. Open the pane again and confirm the switch for "Glint".')
    process.exit(1)
  }

  if (before.accessibility && before.screen_recording) {
    console.log('\nBoth grants already live. Nothing to do.')
    process.exit(0)
  }

  // Raise the system prompts, then land the user on the exact panes.
  await client.call('request_permissions', { which: 'all' })
  await client.call('request_permissions', { which: 'accessibility', open_pane: 'accessibility' })
  await client.call('request_permissions', { which: 'screen-recording', open_pane: 'screen recording' })

  console.log('\nTwo System Settings panes were opened.')
  console.log('Enable "Glint" in BOTH:')
  console.log('  Privacy & Security > Accessibility')
  console.log('  Privacy & Security > Screen & System Audio Recording')
  console.log('\nmacOS caches Screen Recording inside a running process, so finish with:')
  console.log('  npm run permissions -- --restart')
} finally {
  try { await client.close() } catch { /* ignore */ }
}
