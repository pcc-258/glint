import { HelperClient } from '../lib/helper-client.js'
import { resolveHelperPath } from '../lib/resolve-helper.js'
const c = new HelperClient({ helperPath: resolveHelperPath() })
try {
  const p = await c.call('permissions')
  console.log(`accessibility=${p.accessibility} screen_recording=${p.screen_recording} pid=${p.helper_pid}`)
} finally { await c.close() }
