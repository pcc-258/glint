#!/usr/bin/env node
/**
 * Static checks that do not need a Windows machine.
 *
 * Windows is Rust now, and the Rust sources are typechecked for real two ways: on
 * macOS against the installed `x86_64-pc-windows-msvc` target during development, and
 * on `windows-latest` in CI. What remains worth checking here, on any machine, is
 * that the Windows half is actually present and wired — i.e. that it has not
 * quietly been stubbed out or dropped from the module list, which is a kind of
 * breakage a compiler would not catch.
 *
 * This is not a substitute for a compiler. It runs in the normal `npm test` so the
 * macOS work is not blocked by it.
 *
 *   node scripts/check-windows-static.mjs
 */
import { readFileSync, existsSync } from 'node:fs'
import { join } from 'node:path'

const ROOT = new URL('..', import.meta.url).pathname
const CRATE = join(ROOT, 'native-rs')

let failures = 0
function check(label, ok, detail) {
  if (ok) console.log(`  ok    ${label}`)
  else {
    failures += 1
    console.log(`  FAIL  ${label}${detail ? ` — ${detail}` : ''}`)
  }
}

function read(path) {
  try {
    return readFileSync(join(CRATE, path), 'utf8')
  } catch {
    return ''
  }
}

/** Strip comments so a check about code does not fire on prose that mentions it. */
function codeOnly(source) {
  return source
    .replace(/\/\*[\s\S]*?\*\//gu, '')
    .replace(/\/\/[^\n]*/gu, '')
}

const windowsSource = read('src/windows.rs')
const windows = codeOnly(windowsSource)
const overlay = read('src/overlay_windows.rs')
const keys = read('src/windows_keys.rs')
const platform = read('src/platform.rs')
const lib = read('src/lib.rs')

console.log('Windows platform (Rust)')
check('windows.rs exists', windows.length > 0)
check('overlay_windows.rs exists', overlay.length > 0)
check('windows_keys.rs exists', keys.length > 0)
check('windows module is compiled into the crate', /pub mod windows;/.test(lib))
check('overlay module is compiled into the crate', /pub mod overlay_windows;/.test(lib))
check('Platform is implemented', /impl crate::platform::Platform for WindowsPlatform/.test(windows))

// The defining constraint of the product: input must not go through SendInput.
check(
  'input does not use SendInput',
  !/SendInput|send_input/.test(windows),
  'SendInput types into whatever has focus, which is the behaviour this project exists to avoid',
)
check('input goes through PostMessage', /PostMessageW/.test(windows))
check('capture prefers PrintWindow with full content', /PW_RENDERFULLCONTENT/.test(windows))

// Every trait method must be present, or the crate would not compile on Windows at
// all — but a missing one here is the symptom of a half-finished port, so it is
// worth naming.
const required = [
  'fn list_windows(',
  'fn find_window(',
  'fn capture_window(',
  'fn accessibility(',
  'fn perform_action(',
  'fn set_value(',
  'fn move_pointer(',
  'fn click(',
  'fn drag(',
  'fn scroll(',
  'fn press_key(',
  'fn hold_key(',
  'fn type_text(',
  'fn identify(',
  'fn running_apps(',
  'fn launch(',
  'fn activate(',
  'fn raise_window(',
  'fn accessibility_trusted(',
  'fn ask_access(',
]
for (const method of required) {
  check(`Windows implements ${method.replace(/\($|\(/g, '').replace(/fn /g, '')}`, windows.includes(method))
}

// The overlay must be click-through and non-activating, or it would steal the
// user's clicks, which is the same promise macOS keeps with panel flags.
check('overlay sets WS_EX_TRANSPARENT', /WS_EX_TRANSPARENT/i.test(overlay) || /TRANSPARENT/i.test(overlay))
check('overlay sets WS_EX_NOACTIVATE', /WS_EX_NOACTIVATE/i.test(overlay) || /NOACTIVATE/i.test(overlay))

// The shared vocabulary must not have drifted: both platforms read the same chord
// parser, so a Windows-only spelling would be a protocol difference.
check('windows_keys uses the shared chord parser', /crate::keys::/.test(keys) || /crate::keys::Chord/.test(keys))
check('platform trait still declares input_delivery_name', platform.includes('fn input_delivery_name'))

// The crate must still declare a Windows dependency block, or the target would
// fail to build for a reason unrelated to the code.
const cargo = read('Cargo.toml')
check('Cargo.toml has a Windows target dependency on the win32 crate', /windows = \{/.test(cargo))
check('native-rs/target is git-ignored', existsSync(join(ROOT, '.gitignore')) && readFileSync(join(ROOT, '.gitignore'), 'utf8').includes('native-rs/target/'))

if (failures === 0) {
  console.log('\nStatic checks passed. (Typechecking happens on windows-latest; see .github/workflows/windows.yml.)')
} else {
  console.log(`\n${failures} check(s) failed.`)
}
process.exit(failures === 0 ? 0 : 1)
