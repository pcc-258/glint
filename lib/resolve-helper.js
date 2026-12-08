/**
 * Locate the installed Glint helper.
 *
 * The helper must run from a stable path signed by a stable identity, because
 * macOS ties Accessibility and Screen Recording grants to that pair. Everything
 * here therefore prefers the installed application and only falls back to a
 * development copy, warning that grants made against a dev copy may not carry over.
 */
import { existsSync, statSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const EXECUTABLE_NAME = 'Glint'
const INSTALLED_APP = '/Applications/Glint.app'

const packageRoot = resolve(fileURLToPath(new URL('..', import.meta.url)))

/** Candidate bundles, most preferred first. */
export function helperCandidates() {
  const candidates = []
  if (process.env.DSH_CU_HELPER_PATH) candidates.push(process.env.DSH_CU_HELPER_PATH)
  if (process.env.DSH_CU_INSTALL_DIR) {
    candidates.push(join(process.env.DSH_CU_INSTALL_DIR, 'Glint.app', 'Contents', 'MacOS', EXECUTABLE_NAME))
  }
  candidates.push(join(INSTALLED_APP, 'Contents', 'MacOS', EXECUTABLE_NAME))
  const local = join(packageRoot, 'native', 'bin', 'Glint.app', 'Contents', 'MacOS', EXECUTABLE_NAME)
  candidates.push(local)
  candidates.push(join(packageRoot, 'native', 'bin', EXECUTABLE_NAME))
  return candidates
}

/** Resolve the first existing helper executable. */
export function resolveHelperPath() {
  for (const candidate of helperCandidates()) {
    try {
      if (statSync(candidate).isFile()) return candidate
    } catch {
      /* keep looking */
    }
  }
  return undefined
}

/** True when the helper is installed and executable. */
export function helperReady() {
  const path = resolveHelperPath()
  if (!path) return false
  try {
    return (statSync(path).mode & 0o111) !== 0
  } catch {
    return false
  }
}

/** Whether the resolved helper is the installed copy rather than a dev build. */
export function helperIsInstalled() {
  const path = resolveHelperPath()
  return Boolean(path && path.startsWith(`${INSTALLED_APP}/`))
}

export function helperMissingMessage() {
  return [
    'The Glint native helper was not found.',
    'Searched:',
    ...helperCandidates().map((candidate) => `  - ${candidate}`),
    '',
    'Install it with: npm run build:native',
    '(that builds the app, signs it with a stable local identity, and installs it to /Applications/Glint.app)',
  ].join('\n')
}

/** Bundle path (…/Glint.app) for whichever helper was resolved. */
export function bundlePathFor(helperPath) {
  return helperPath.replace(/\/Contents\/MacOS\/[^/]+$/u, '')
}

export { packageRoot, INSTALLED_APP, EXECUTABLE_NAME }
