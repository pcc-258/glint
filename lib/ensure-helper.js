/**
 * Get the native helper installed, or explain precisely what to do.
 *
 * The install story has three moments where a user (or an agent) can end up stuck,
 * and each gets a different treatment:
 *
 *   1. **Helper already present** — nothing happens, no network, no delay.
 *   2. **Helper missing, network available** — install it silently. A plugin that
 *      can fetch its own dependency should not make the user run a second command.
 *   3. **Helper missing, install impossible** — fail with the exact command to run
 *      and the exact reason it failed, so the next step is unambiguous.
 *
 * Case 2 is the one that matters for agents: a model reading a README will not
 * reliably run two commands in order, but it will call a tool.
 */
import { spawn } from 'node:child_process'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { helperReady, helperIsInstalled, helperMissingMessage, resolveHelperPath, packageRoot, INSTALLED_APP } from './resolve-helper.js'

/** Where the installer script lives, used for the out-of-process install. */
const INSTALLER = join(packageRoot, 'scripts', 'install-helper.mjs')

/**
 * Run the helper installer as a child process.
 *
 * Out of process on purpose: it shells out to codesign, cp, and pkill, and a
 * failure there must not take the host down. Its output is captured so the error
 * can quote the real reason instead of a status code.
 *
 * @param {number} timeoutMs
 * @returns {Promise<{ok: boolean, output: string}>}
 */
function runInstaller(timeoutMs = 180_000) {
  return new Promise((resolve) => {
    if (!existsSync(INSTALLER)) {
      resolve({ ok: false, output: `installer missing at ${INSTALLER}` })
      return
    }
    const child = spawn(process.execPath, [INSTALLER], {
      stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...process.env },
    })
    let output = ''
    const append = (chunk) => { output = (output + chunk).slice(-8000) }
    child.stdout.on('data', append)
    child.stderr.on('data', append)

    const timer = setTimeout(() => {
      try { child.kill('SIGTERM') } catch { /* already gone */ }
      resolve({ ok: false, output: `${output}\n(installer timed out after ${timeoutMs}ms)` })
    }, timeoutMs)

    child.on('error', (error) => {
      clearTimeout(timer)
      resolve({ ok: false, output: `${output}\n${error.message}` })
    })
    child.on('exit', (code) => {
      clearTimeout(timer)
      resolve({ ok: code === 0, output })
    })
  })
}

/**
 * Resolve a usable helper path, installing one if necessary.
 *
 * @param {object} options
 * @param {string} [options.configuredPath] explicit path from plugin config
 * @param {boolean} [options.autoInstall] install a missing helper (default true)
 * @param {(message: string) => void} [options.log]
 * @returns {Promise<string>} absolute path to a ready helper
 * @throws when no helper is available and one cannot be installed
 */
export async function ensureHelper(options = {}) {
  const { configuredPath, autoInstall = true, log = () => {} } = options

  // 1. Already usable.
  if (configuredPath) {
    if (existsSync(configuredPath)) return configuredPath
    throw new Error([
      `The configured helper_path does not exist: ${configuredPath}`,
      'Either fix the path in the plugin config, or clear it to use the default install.',
    ].join('\n'))
  }
  const existing = resolveHelperPath()
  // A dev copy satisfies `helperReady` but is the wrong thing to run: macOS ties
  // Accessibility and Screen Recording to the *installed* bundle at its installed
  // path, so a copy under native/bin answers the protocol and is granted nothing.
  // Treating that as "ready" is how a user ends up with a helper that silently
  // cannot do anything, so only the installed copy counts.
  if (existing && helperReady() && helperIsInstalled()) {
    // Installed copy exists. The version check lives in the installer (the
    // Info.plist version must match package.json); ensureHelper only needs to
    // know a helper exists here - a stale helper is replaced by the installer
    // on the upgrade path (`npm run setup` / install.sh), not mid-session.
    return existing
  }
  if (existing && helperReady() && !helperIsInstalled()) {
    log(`Glint helper found at ${existing}, but it is a development copy. ` +
      'Installing to the stable path so macOS grants apply to it.')
  }

  // 2. Missing (or only a dev copy): try to install.
  if (autoInstall) {
    log('Glint native helper is missing; installing it now (one time).')
    const result = await runInstaller()
    const installed = resolveHelperPath()
    if (result.ok && installed && helperReady()) {
      log(`Glint helper installed at ${installed}`)
      return installed
    }

    // 3. Could not install: say exactly why, and what to run.
    throw new Error([
      'The Glint native helper is not installed, and installing it automatically failed.',
      '',
      'Installer output:',
      result.output.trim().split('\n').slice(-12).map((line) => `  ${line}`).join('\n'),
      '',
      helperMissingMessage(),
    ].join('\n'))
  }

  throw new Error(helperMissingMessage())
}

export { INSTALLED_APP }
