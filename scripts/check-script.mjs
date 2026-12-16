#!/usr/bin/env node
/**
 * Unit tests for glint_script's parser, executor and transcript. No helper,
 * no screen: every protocol call is a fake that records what was asked.
 *
 *   node scripts/check-script.mjs
 */
import { parseScript, runScript, renderScriptTranscript, ScriptSyntaxError } from '../lib/script.js'

let failures = 0
function check(label, condition, detail) {
  if (condition) console.log(`  ok    ${label}`)
  else {
    failures += 1
    console.log(`  FAIL  ${label}${detail ? ` — ${detail}` : ''}`)
  }
}

function fakeHelper(handlers = {}) {
  const calls = []
  const call = async (method, params) => {
    calls.push({ method, params })
    if (handlers[method]) return handlers[method](params, calls)
    if (method === 'snapshot') {
      return {
        snapshot_id: `s${String(calls.length).padStart(6, '0')}`,
        window_id: params.window_id,
        element_count: 3,
        truncated: false,
        tree_markdown: '# window 100 "Test"\nsnapshot_id=s000001\n\n[0] AXWindow\n[1] AXButton "OK"\n[2] AXTextField ""',
        changed: true,
      }
    }
    if (method === 'click') return { method, button: params.button ?? 'left', target: 'element s000001:1 AXButton', delivered_via: 'CGEventPostToPid' }
    if (method === 'type_text') return { characters: [...params.text].length, delivered_via: 'CGEventPostToPid' }
    if (method === 'press_key') return { method, delivered_via: 'CGEventPostToPid' }
    if (method === 'scroll') return { dx: params.dx ?? 0, dy: params.dy ?? 0 }
    if (method === 'perform_action') return { action: params.action, element_token: params.element_token, role: 'AXButton' }
    if (method === 'hold_key') return { key: params.key, down: params.down }
    return { method }
  }
  return { calls, call }
}

console.log('parser')
{
  const program = parseScript('snap 1756 settle=400\nclick @12\ntype @4 "hello world"\nkey cmd+s # comment\nwait 300')
  check('parses five top-level statements', program.length === 5, `${program.length}`)
  check('snap carries window and settle', program[0].window === 1756 && program[0].settle_ms === 400)
  check('click @12 is an index target', program[1].target.kind === 'index' && program[1].target.index === 12)
  check('type target + quoted text', program[2].target.kind === 'index' && program[2].text === 'hello world')
  check('key chord', program[3].chord === 'cmd+s')
  check('wait ms', program[4].ms === 300)
}
{
  const program = parseScript('snap 100\nshot max=800 path=/tmp/x.png')
  check('shot parses with max and path', program[1].command === 'shot' && program[1].max_dimension === 800 && program[1].path === '/tmp/x.png')
}
{
  const program = parseScript('repeat 3 {\n  key down\n}\nif changed {\n  log yes\n} else {\n  log no\n}')
  check('repeat block parsed', program[0].type === 'repeat' && program[0].count === 3 && program[0].body.length === 1)
  check('if/else parsed', program[1].type === 'if' && program[1].cond === 'changed' && program[1].thenBody.length === 1 && program[1].elseBody.length === 1)
}
{
  const program = parseScript('snap 42 query="two words" full=true\nlog hello world')
  check('quoted option value keeps spaces', program[0].query === 'two words')
  check('log keeps bare words', program[1].text === 'hello world')
}
{
  let error
  try { parseScript('click ""') } catch (caught) { error = caught }
  check('string where a target belongs is a syntax error', error instanceof ScriptSyntaxError, error?.message)
}
{
  let error
  try { parseScript('snap 1\nrepeat 2 {\n key a\n') } catch (caught) { error = caught }
  check('unclosed block is a syntax error', error instanceof ScriptSyntaxError && /missing "\}"/u.test(error.message), error?.message)
}
{
  let error
  try { parseScript('break') } catch (caught) { error = caught }
  check('break outside a loop is a syntax error', error instanceof ScriptSyntaxError)
}
{
  let error
  try { parseScript('wait 999999') } catch (caught) { error = caught }
  check('wait is capped', error instanceof ScriptSyntaxError)
}

console.log('\nexecution')
{
  const helper = fakeHelper()
  const result = await runScript({ code: 'snap 100\nclick @1\ntype @2 "hi"\nkey cmd+s', window_id: 100, call: helper.call })
  check('ok transcript', result.ok === true, JSON.stringify(result.error))
  check('all four steps recorded', result.steps.length === 4, `${result.steps.length}`)
  check('click used token from the script snapshot', helper.calls[1].params.element_token === 's000001:1', helper.calls[1].params.element_token)
  check('type used token from the script snapshot', helper.calls[2].params.element_token === 's000001:2')
  check('snap params include window', helper.calls[0].params.window_id === 100)
  const text = renderScriptTranscript(result)
  check('transcript lists steps and tree', text.includes('glint_script ok') && text.includes('1. snap 100') && text.includes('last snapshot'), text.slice(0, 200))
}
{
  // The snapshot call is the one that took the snapshot; its id is what @N uses.
  const helper = fakeHelper({
    snapshot: (params, calls) => ({
      snapshot_id: `s00000${calls.length}`, window_id: params.window_id,
      element_count: 5, truncated: false,
      tree_markdown: '# window 100\nsnapshot_id=s000001\n\n[0] AXWindow\n[1] AXButton "OK"',
      changed: false, tree_is_diff: true,
    }),
  })
  const result = await runScript({ code: 'snap 100\nclick @1', call: helper.call })
  check('uses the id the helper returned', helper.calls[1].params.element_token === 's000001:1', helper.calls[1].params.element_token)
  check('unchanged flag reported in summary', result.steps[0].summary.includes('unchanged'), result.steps[0].summary)
}
{
  // A failing step stops the script and reports exactly which line failed.
  const helper = fakeHelper({
    click: () => { const error = new Error('stale token'); error.code = 'STALE_TOKEN'; throw error },
  })
  const result = await runScript({ code: 'snap 100\nclick @1\nkey cmd+s', window_id: 100, call: helper.call })
  check('failure is reported', result.ok === false)
  check('failed step is the click', result.failed_step === 2, `${result.failed_step}`)
  check('error code carried', result.error?.code === 'STALE_TOKEN')
  check('hint names the recovery', /snap again/u.test(result.error?.hint ?? ''), result.error?.hint)
  check('later steps did not run', helper.calls.length === 2, `${helper.calls.length}`)
  const text = renderScriptTranscript(result)
  check('transcript shows the failure line', text.includes('FAILED at step 2') && text.includes('STALE_TOKEN'), text.slice(0, 240))
}
{
  // Held keys are released even when a later step fails.
  const helper = fakeHelper({
    type_text: () => { throw Object.assign(new Error('no'), { code: 'SECURE_INPUT_ACTIVE' }) },
  })
  const result = await runScript({ code: 'snap 100\nhold shift\ntype "x"', window_id: 100, call: helper.call })
  check('script failed', result.ok === false)
  const releases = helper.calls.filter((c) => c.method === 'hold_key' && c.params.down === false)
  check('held key was released on failure', releases.length === 1 && releases[0].params.key === 'shift', JSON.stringify(helper.calls.map((c) => c.method)))
  check('result names released keys', Array.isArray(result.released_keys) && result.released_keys[0] === 'shift')
}
{
  // repeat + if changed: type into the field until the tree reports no change.
  let n = 0
  const helper = fakeHelper({
    snapshot: (params) => {
      n += 1
      return {
        snapshot_id: `s${String(n).padStart(6, '0')}`, window_id: params.window_id,
        element_count: 4, truncated: false,
        tree_markdown: '# window 100\nsnapshot_id=s000001\n[0] AXWindow',
        changed: n <= 2,
      }
    },
  })
  const result = await runScript({
    code: 'snap 100\nrepeat 3 {\n  snap 100\n  if changed { key down } else { break }\n}',
    window_id: 100,
    call: helper.call,
  })
  check('loop with if/else/break completes', result.ok === true, JSON.stringify(result.error))
  const keys = helper.calls.filter((c) => c.method === 'press_key').length
  check('if changed ran once and else broke', keys === 1, `pressed ${keys} times`)
}
{
  // Step cap and default window.
  const helper = fakeHelper()
  const result = await runScript({ code: 'repeat 5 { mouse_placeholder }', call: helper.call })
    .catch((error) => ({ thrown: error }))
  // mouse_placeholder is not a command, so this is a syntax error.
  check('unknown command rejected before any call', result.ok === false && result.error?.code === 'SCRIPT_SYNTAX' && helper.calls.length === 0)
  const capped = await runScript({ code: 'repeat 5 { key a }', window_id: 100, max_steps: 3, call: helper.call })
  check('max_steps stops the loop', capped.ok === false && capped.error?.code === 'SCRIPT_LIMIT', JSON.stringify(capped.error))
}
{
  // drag with mixed targets and type with no snap uses window_id default.
  const helper = fakeHelper()
  const result = await runScript({ code: 'snap 77\ndrag @1 100,200 dur=300\ntype "abc"', window_id: 77, call: helper.call })
  check('drag from a token to pixels works', result.ok === true, JSON.stringify(result.error))
  check('drag from token is passed as token', typeof helper.calls[1].params.from_element_token === 'string' && helper.calls[1].params.to_x === 100, JSON.stringify(helper.calls[1]?.params))
  check('default-window type reaches the helper', helper.calls[2].params.window_id === 77 && helper.calls[2].params.text === 'abc')
}
{
  // @N without a snap fails cleanly, and the type-less default window works.
  const helper = fakeHelper()
  const result = await runScript({ code: 'click @1', window_id: 77, call: helper.call })
  check('@N without a prior snap fails cleanly', result.ok === false && /snap first/u.test(result.error?.message ?? ''), result.error?.message)
  check('no helper call was made for the invalid target', helper.calls.length === 0)
}

console.log(failures === 0 ? '\nAll script checks passed.' : `\n${failures} check(s) failed.`)
process.exit(failures === 0 ? 0 : 1)
