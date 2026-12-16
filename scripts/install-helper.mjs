#!/usr/bin/env node
/**
 * Install Glint's native helper, preferring a prebuilt release artifact.
 *
 * Why prefer a download: the helper is a Rust binary that needs a toolchain to
 * compile. Most users do not have one, and should not have to install a compiler
 * to use a plugin. So the release carries signed, ready-to-run bundles, and this
 * script only compiles when no artifact matches.
 *
 * Order of preference:
 *   1. An already-installed bundle with the right signature — nothing to do.
 *   2. A prebuilt artifact for this CPU from the GitHub release.
 *   3. Compile from source (requires Xcode command line tools).
 *
 * Every path ends by installing to /Applications/Glint.app with the stable
 * designated requirement, so macOS keeps the user's grants.
 *
 *   node scripts/install-helper.mjs
 *   node scripts/install-helper.mjs --force-download
 *   node scripts/install-helper.mjs --force-build
 */
import { spawn, spawnSync } from 'node:child_process'
import { existsSync, mkdirSync, rmSync, chmodSync, statSync, writeFileSync, readFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { tmpdir } from 'node:os'
import { fileURLToPath } from 'node:url'

const ROOT = fileURLToPath(new URL('..', import.meta.url)).replace(/\/$/u, '')
const REPO = 'pcc-258/glint'
const APP_NAME = 'Glint'
const INSTALL_DIR = process.env.DSH_CU_INSTALL_DIR || '/Applications'
const TARGET_APP = join(INSTALL_DIR, `${APP_NAME}.app`)
const BUNDLE_ID = 'com.local.dsh.computer-use'

const argv = process.argv.slice(2)
const forceDownload = argv.includes('--force-download')
const forceBuild = argv.includes('--force-build')

function log(message) {
  console.log(message)
}

function fail(message) {
  console.error(`\nError: ${message}`)
  process.exit(1)
}

/** Read the version this checkout is at. */
function packageVersion() {
  return JSON.parse(readFileSync(join(ROOT, 'package.json'), 'utf8')).version
}

/** The version of an installed Glint.app, from its Info.plist. */
function installedBundleVersion(appPath = TARGET_APP) {
  const plist = join(appPath, 'Contents', 'Info.plist')
  if (!existsSync(plist)) return undefined
  const r = spawnSync('/usr/libexec/PlistBuddy', ['-c', 'Print :CFBundleShortVersionString', plist], { encoding: 'utf8' })
  return r.status === 0 ? r.stdout.trim() : undefined
}

/**
 * Whether an installed bundle is current: right signature requirement *and*
 * right version. Checking the version too matters after an upgrade: the
 * plugin's package.json moves on, the installed /Applications/Glint.app from
 * the previous release is still signed correctly, and an installer that only
 * checked the signature would keep the stale helper forever.
 */
function installedIsValid() {
  if (!existsSync(TARGET_APP)) return false
  const result = spawnSync('codesign', ['-d', '-r-', TARGET_APP], { encoding: 'utf8' })
  const output = `${result.stdout}${result.stderr}`
  if (!output.includes(`identifier "${BUNDLE_ID}"`)) return false
  const wanted = packageVersion()
  const have = installedBundleVersion()
  // A dev checkout before this version stamping reports 0.1.0 or nothing: treat
  // a missing/mismatched version as stale so the upgrade actually replaces it.
  return have === wanted
}

function cpuArch() {
  return process.arch === 'arm64' ? 'arm64' : 'x64'
}

/**
 * Install a staged .app into the fixed path, replacing any running instance.
 * LaunchServices is told to re-read the bundle so it launches this copy.
 */
function installBundle(stagePath) {
  log(`==> installing to ${TARGET_APP}`)
  spawnSync('pkill', ['-x', APP_NAME], { stdio: 'ignore' })
  spawnSync('sleep', ['0.3'])
  rmSync(TARGET_APP, { recursive: true, force: true })
  const copy = spawnSync('cp', ['-R', stagePath, TARGET_APP], { encoding: 'utf8' })
  if (copy.status !== 0) fail(`could not copy the bundle: ${copy.stderr}`)
  spawnSync('chmod', ['+x', join(TARGET_APP, 'Contents', 'MacOS', APP_NAME)])

  const lsregister = '/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister'
  if (existsSync(lsregister)) spawnSync(lsregister, ['-f', TARGET_APP], { stdio: 'ignore' })
}

/** Verify the signature and requirement of a staged bundle. */
function verifyBundle(stagePath) {
  const verify = spawnSync('codesign', ['--verify', '--deep', '--strict', stagePath], { encoding: 'utf8' })
  if (verify.status !== 0) return `signature check failed: ${verify.stderr.trim()}`
  const requirement = spawnSync('codesign', ['-d', '-r-', stagePath], { encoding: 'utf8' })
  const text = `${requirement.stdout}${requirement.stderr}`
  if (!text.includes(`identifier "${BUNDLE_ID}"`)) {
    return 'bundle is missing the stable designated requirement, so macOS grants would not persist'
  }
  return undefined
}

/** Download and unpack the release artifact for this CPU. */
async function downloadArtifact() {
  const version = packageVersion()
  const arch = cpuArch()
  const asset = `glint-helper-macos-${arch}.zip`
  const url = `https://github.com/${REPO}/releases/download/v${version}/${asset}`

  log(`==> looking for a prebuilt helper: ${asset} (v${version})`)
  const response = await fetch(url, { redirect: 'follow' })
  if (!response.ok) {
    log(`    not available (HTTP ${response.status})`)
    return undefined
  }

  const work = join(tmpdir(), `glint-download-${process.pid}`)
  mkdirSync(work, { recursive: true })
  const zipPath = join(work, asset)
  const bytes = Buffer.from(await response.arrayBuffer())
  writeFileSync(zipPath, bytes)
  log(`    downloaded ${(bytes.length / 1024 / 1024).toFixed(1)} MB`)

  const unzip = spawnSync('unzip', ['-q', '-o', zipPath, '-d', work], { encoding: 'utf8' })
  if (unzip.status !== 0) fail(`could not unpack the artifact: ${unzip.stderr}`)

  const staged = join(work, `${APP_NAME}.app`)
  if (!existsSync(staged)) fail('the artifact did not contain Glint.app')
  chmodSync(join(staged, 'Contents', 'MacOS', APP_NAME), 0o755)

  const problem = verifyBundle(staged)
  if (problem) fail(`the downloaded helper is not usable: ${problem}`)
  return staged
}

/** Compile from source. Requires a Rust toolchain. */
function buildFromSource() {
  log('==> building from source')
  const cargo = spawnSync('cargo', ['--version'], { encoding: 'utf8', env: { ...process.env, PATH: `${process.env.HOME}/.cargo/bin:${process.env.PATH}` } })
  if (cargo.status !== 0) {
    fail([
      'No prebuilt helper is available for this Mac, and Rust is not installed.',
      'Install the Rust toolchain, then retry:',
      '  curl https://sh.rustup.rs -sSf | sh',
      '  # or: brew install rust',
    ].join('\n'))
  }
  // --no-install: the build script only stages; installBundle() below performs
  // the single install to the fixed path. Letting both install would copy the
  // bundle twice and, worse, let the two locations drift apart.
  const build = spawnSync('bash', [join(ROOT, 'scripts', 'build-native.sh'), '--no-install'], {
    stdio: 'inherit',
    // cargo lives in ~/.cargo/bin, which is not on PATH for a LaunchServices child
    // or a GUI terminal that has not sourced a shell profile.
    env: { ...process.env, PATH: `${process.env.HOME}/.cargo/bin:${process.env.PATH}` },
  })
  if (build.status !== 0) fail('the source build failed')
  const staged = join(ROOT, 'native', 'bin', `${APP_NAME}.app`)
  if (!existsSync(staged)) fail(`the build reported success but produced no bundle at ${staged}`)
  return staged
}

// ---- main ------------------------------------------------------------------

if (!forceDownload && !forceBuild && installedIsValid()) {
  log(`==> ${TARGET_APP} is already installed at v${installedBundleVersion()} with the stable signature; nothing to do.`)
  log('    Use --force-download or --force-build to replace it.')
  process.exit(0)
}
if (!forceDownload && !forceBuild && existsSync(TARGET_APP)) {
  log(`==> installed ${TARGET_APP} is v${installedBundleVersion() ?? 'unknown'} but this plugin is v${packageVersion()}; updating.`)
}

let staged
if (!forceBuild) {
  staged = await downloadArtifact()
}
if (!staged) {
  staged = buildFromSource()
}

installBundle(staged)

if (!installedIsValid()) {
  fail('the installed bundle failed its signature check')
}

log('\n==> done. Glint is installed.')
log(`    app: ${TARGET_APP}`)
log('\nNext, grant it permission once:')
log('    npm run permissions')
log('  then, after flipping the two switches in System Settings:')
log('    npm run permissions -- --restart')
