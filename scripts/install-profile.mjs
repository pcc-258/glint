#!/usr/bin/env node
/**
 * Install the plugin into a DSH desktop profile.
 *
 * DSH profiles compose a tree from `package.json` dependencies plus
 * `dsh.profile.bundles`; this script adds the link dependency and appends the
 * bundle entry, keeping a timestamped backup of both edits.
 *
 *   node scripts/install-profile.mjs            install
 *   node scripts/install-profile.mjs --dry-run  show the edits only
 *   node scripts/install-profile.mjs --uninstall
 */
import { readFileSync, writeFileSync, copyFileSync, existsSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { homedir } from 'node:os'

const PLUGIN_NAME = '@local/dsh-computer-use'
const argv = process.argv.slice(2)
const dryRun = argv.includes('--dry-run')
const uninstall = argv.includes('--uninstall')

const pluginRoot = resolve(new URL('..', import.meta.url).pathname)
const profileName = argv.includes('--profile')
  ? argv[argv.indexOf('--profile') + 1]
  : 'desktop'
// DSH_HOME must win over $HOME: the installer supports installing into a custom
// DSH home, and silently writing to ~/.dsh would edit the wrong profile.
const dshHome = process.env.DSH_HOME || join(homedir(), '.dsh')
const profileDir = join(dshHome, 'profiles', profileName)
const packagePath = join(profileDir, 'package.json')

if (!existsSync(packagePath)) {
  console.error(`No profile at ${packagePath}. Pass --profile <name> to choose one.`)
  process.exit(1)
}

const stamp = new Date().toISOString().replace(/[:.]/gu, '-')
const original = readFileSync(packagePath, 'utf8')
const pkg = JSON.parse(original)

pkg.dependencies ??= {}
pkg.dsh ??= {}
pkg.dsh.profile ??= {}
pkg.dsh.profile.bundles ??= []

if (uninstall) {
  delete pkg.dependencies[PLUGIN_NAME]
  pkg.dsh.profile.bundles = pkg.dsh.profile.bundles.filter((b) => b !== PLUGIN_NAME)
} else {
  pkg.dependencies[PLUGIN_NAME] = `link:${pluginRoot}`
  if (!pkg.dsh.profile.bundles.includes(PLUGIN_NAME)) {
    pkg.dsh.profile.bundles.push(PLUGIN_NAME)
  }
}

const next = `${JSON.stringify(pkg, null, 2)}\n`
console.log(`${uninstall ? 'Removing' : 'Installing'} ${PLUGIN_NAME} ${uninstall ? 'from' : 'into'} ${profilePath()}`)
console.log(`  dependency: ${pkg.dependencies[PLUGIN_NAME] ?? '(removed)'}`)
console.log(`  bundles: ${pkg.dsh.profile.bundles.join(', ') || '(none)'}`)

if (dryRun) {
  console.log('\n--dry-run: no files written.')
  process.exit(0)
}

copyFileSync(packagePath, `${packagePath}.bak-${stamp}`)
writeFileSync(packagePath, next)

// A dependency without a bundle entry is invisible to DSH: the package is on disk
// and never mounted, so the tools do not exist and the model reaches for some other
// way to read a window - which is exactly how a host ends up bypassing this plugin
// instead of being constrained by it. Checking after the write is what turns that
// silent no-op into a loud one.
const written = JSON.parse(readFileSync(packagePath, 'utf8'))
const mounted = (written.dsh?.profile?.bundles) ?? []
const isMounted = mounted.includes(PLUGIN_NAME)

console.log(`\nWrote ${packagePath} (backup: package.json.bak-${stamp})`)
if (!isMounted) {
  console.error(`\n${PLUGIN_NAME} is a dependency but is NOT in dsh.profile.bundles,`)
  console.error('so DSH will not load it. Add it to the bundles list and restart.')
  process.exit(1)
}
console.log(`  mounted: ${PLUGIN_NAME}`)
if (mounted.length > 0) {
  const others = mounted.filter((b) => b !== PLUGIN_NAME)
  console.log(`  alongside ${others.length} other bundle(s): ${others.join(', ') || '(none)'}`)
}
console.log('Restart DeepSeek Harness to mount the plugin.')

function profilePath() {
  return profileName
}
