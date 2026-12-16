/**
 * Model-facing tool schemas.
 *
 * Design rules that mirror Codex's computer-use surface:
 *  - one observation tool per modality (screenshot, accessibility snapshot)
 *  - one action tool per gesture family, each taking either an element token or
 *    screenshot pixel coordinates
 *  - every action requires a window id, so the agent can never act on "whatever
 *    happens to be under the mouse"
 */

const windowId = {
  type: 'integer',
  description: 'Target window id from glint_list_windows. Actions are delivered to this exact window.',
  required: true,
}

const elementOrPoint = {
  element_token: {
    type: 'string',
    description: 'Element token from glint_snapshot, formatted "<snapshot_id>:<index>". Preferred over pixels.',
  },
  x: { type: 'number', description: 'X in the latest screenshot pixels of this window (origin top-left).' },
  y: { type: 'number', description: 'Y in the latest screenshot pixels of this window (origin top-left).' },
  relative: { type: 'boolean', description: 'Interpret x,y as integer thousandths of the window width/height (0-999).' },
  window_points: { type: 'boolean', description: 'Interpret x,y as points inside the window rather than screenshot pixels.' },
}

const modifiers = {
  type: 'array',
  items: { type: 'string', enum: ['command', 'shift', 'option', 'control', 'function', 'cmd', 'alt', 'ctrl', 'meta', 'fn'] },
  description: 'Modifier keys held during the action.',
}

export const tools = [
  {
    name: 'glint_permissions',
    description:
      'Report macOS Accessibility and Screen Recording status for the computer-use helper, plus whether the screen is locked. '
      + 'Call this first; input silently fails without Accessibility. '
      + 'Set request=true to open the system prompts when a permission is missing.',
    parameters: {
      request: { type: 'boolean', description: 'Ask macOS to prompt for any missing permission.' },
    },
  },
  {
    name: 'glint_list_apps',
    description:
      'List macOS applications. Returns running apps with their pids and a frontmost flag, plus installed-but-not-running apps. '
      + 'Pass a query to filter by name or bundle id.',
    parameters: {
      query: { type: 'string', description: 'Case-insensitive filter on app name or bundle id.' },
      running_only: { type: 'boolean', description: 'Only report currently running apps.' },
    },
  },
  {
    name: 'glint_list_windows',
    description:
      'List windows known to the window server, including off-screen and other-Space windows. '
      + 'Every window reports window_id, owning pid, title, bounds in top-left global points, and its own pixel scale (screenshot pixels per point). '
      + 'Also returns `displays`: each active display with id, bounds, main flag and scale; pass a display_id to glint_screenshot to capture that whole screen.',
    parameters: {
      pid: { type: 'integer', description: 'Restrict to one process.' },
      query: { type: 'string', description: 'Case-insensitive filter on window title or owner name.' },
      on_screen_only: { type: 'boolean', description: 'Exclude minimized, hidden and other-Space windows.' },
    },
  },
  {
    name: 'glint_snapshot',
    description:
      'Read the accessibility tree of one window. Rows are addressed as element_token "<snapshot_id>:<index>". '
      + 'This is the cheapest and most reliable way to find controls; use it before falling back to pixel coordinates. '
      + 'If the tree is truncated, raise max_elements or pass query to narrow it. Snapshots expire when a newer snapshot of the same window replaces them.',
    parameters: {
      window_id: windowId,
      max_elements: { type: 'integer', description: 'Cap on nodes walked. Default 250.' },
      max_depth: { type: 'integer', description: 'Cap on traversal depth. Default 25.' },
      query: { type: 'string', description: 'Case-insensitive substring; keeps matching rows and their ancestors.' },
      tree_format: {
        type: 'string',
        enum: ['markdown', 'elements', 'both'],
        description: 'markdown (default) is compact and best for reading; elements is structured JSON.',
      },
      since_previous: {
        type: 'boolean',
        description: 'When the window already has a snapshot, render only the change against it (+ added, - removed, ~ changed) instead of the full tree. Default true; pass false for the whole tree.',
      },
      settle_ms: {
        type: 'integer',
        description: 'After an action, keep re-reading until the tree stops changing (or this many milliseconds pass) before returning. Default 0 (read once). Useful right after a click that opens or loads something.',
      },
    },
  },
  {
    name: 'glint_screenshot',
    description:
      'Capture one window as an image, even if it is behind other windows or on another Space. '
      + 'The returned pixels define the coordinate space for the click/drag/scroll x,y arguments. '
      + 'Pass display_id (from glint_list_windows displays) instead of window_id to capture a whole display. '
      + 'The agent virtual cursor is never included in the image.',
    parameters: {
      window_id: { type: 'integer', description: 'Window id to capture. Omit when display_id is given.' },
      display_id: { type: 'integer', description: 'Capture a whole display by id from glint_list_windows displays.' },
      max_dimension: { type: 'integer', description: 'Cap on the long edge in pixels; use a small value for a cheap preview.' },
    },
  },
  {
    name: 'glint_zoom',
    description: 'Capture a cropped region of a window at native resolution, with a little padding, for reading small text.',
    parameters: {
      window_id: windowId,
      x1: { type: 'number', description: 'Left edge in screenshot pixels.' },
      y1: { type: 'number', description: 'Top edge in screenshot pixels.' },
      x2: { type: 'number', description: 'Right edge in screenshot pixels.' },
      y2: { type: 'number', description: 'Bottom edge in screenshot pixels.' },
    },
  },
  {
    name: 'glint_click',
    description:
      'Click a window at an element token or screenshot pixel. Delivered with CGEventPostToPid, so the real pointer never moves and the window does not need focus. '
      + 'The agent cursor animates to the target and ripples. Re-observe after clicking; apps can ignore background clicks and you must verify the effect.',
    parameters: {
      window_id: windowId,
      ...elementOrPoint,
      button: { type: 'string', enum: ['left', 'right', 'middle'], description: 'Mouse button. Default left.' },
      count: { type: 'integer', description: 'Click count, 1-3. Default 1.' },
      modifiers,
      animate: { type: 'boolean', description: 'Animate the agent cursor. Default true.' },
      move_duration_ms: { type: 'integer', description: 'Cursor travel time in ms. Default 160.' },
    },
  },
  {
    name: 'glint_double_click',
    description: 'Double-click a window at an element token or screenshot pixel. Same delivery guarantees as glint_click.',
    parameters: { window_id: windowId, ...elementOrPoint, modifiers },
  },
  {
    name: 'glint_right_click',
    description: 'Right-click a window at an element token or screenshot pixel, typically to open a context menu.',
    parameters: { window_id: windowId, ...elementOrPoint, modifiers },
  },
  {
    name: 'glint_mouse_move',
    description:
      'Move the agent cursor over a window without clicking, to trigger hover states or to point at something for the human. '
      + 'Omitting x/y parks the cursor at the window centre.',
    parameters: { window_id: windowId, ...elementOrPoint, move_duration_ms: { type: 'integer' } },
  },
  {
    name: 'glint_drag',
    description:
      'Press, move and release inside one window: sliders, text selection, file drops, canvas work. '
      + 'Endpoints accept element tokens or screenshot pixels and can be mixed.',
    parameters: {
      window_id: windowId,
      from_element_token: { type: 'string', description: 'Start element token.' },
      from_x: { type: 'number', description: 'Start X in screenshot pixels.' },
      from_y: { type: 'number', description: 'Start Y in screenshot pixels.' },
      to_element_token: { type: 'string', description: 'End element token.' },
      to_x: { type: 'number', description: 'End X in screenshot pixels.' },
      to_y: { type: 'number', description: 'End Y in screenshot pixels.' },
      relative: { type: 'boolean', description: 'Interpret coordinates as thousandths of the window rect.' },
      window_points: { type: 'boolean', description: 'Interpret coordinates as points inside the window.' },
      duration_ms: { type: 'integer', description: 'Gesture duration. Default 420.' },
      modifiers,
    },
  },
  {
    name: 'glint_scroll',
    description:
      'Scroll inside one window at a point (default: window centre). Positive dy scrolls content down. '
      + 'Pass direction plus amount for a coarse scroll.',
    parameters: {
      window_id: windowId,
      ...elementOrPoint,
      direction: { type: 'string', enum: ['up', 'down', 'left', 'right'] },
      amount: { type: 'integer', description: 'Lines per scroll when direction is used. Default 3.' },
      dx: { type: 'integer', description: 'Horizontal lines; positive moves content left.' },
      dy: { type: 'integer', description: 'Vertical lines; positive moves content up.' },
      pixels_per_line: { type: 'integer', description: 'Pixel scale per line. Default 48.' },
      modifiers,
    },
  },
  {
    name: 'glint_type_text',
    description:
      'Type text into a window. Pass an element_token for a text field to insert through the accessibility API (instant, unicode-safe, no focus needed); '
      + 'otherwise the text is typed as synthesized key events to the target process. '
      + 'Characters not on the current keyboard layout still work because text is delivered as unicode, but keyboard shortcuts must use glint_press_key.',
    parameters: {
      window_id: windowId,
      text: { type: 'string', description: 'Text to insert.', required: true },
      element_token: { type: 'string', description: 'Optional target text field token for AX insertion.' },
      x: { type: 'number', description: 'Optional focus point in screenshot pixels before typing.' },
      y: { type: 'number', description: 'Optional focus point in screenshot pixels before typing.' },
      interval_ms: { type: 'integer', description: 'Delay between synthesized key events. Default 4.' },
    },
  },
  {
    name: 'glint_press_key',
    description:
      'Press a key chord in a window, e.g. "cmd+s", "cmd+shift+t", "return", "escape", "up", "delete". '
      + 'Modifiers can also be given as a separate array. Repeat with repeats for arrow-key navigation.',
    parameters: {
      window_id: windowId,
      key: { type: 'string', description: 'Chord such as "cmd+shift+t" or a bare key name.', required: true },
      modifiers,
      repeats: { type: 'integer', description: 'Times to repeat the chord. Default 1.' },
    },
  },
  {
    name: 'glint_hold_key',
    description:
      'Hold or release a key in a window, for held-modifier navigation such as shift-click ranges or WASD movement. '
      + 'Always release what you hold. macOS releases held keys when the run ends.',
    parameters: {
      window_id: windowId,
      key: { type: 'string', description: 'Key name or chord to hold.', required: true },
      down: { type: 'boolean', description: 'true presses and holds, false releases. Default true.' },
    },
  },
  {
    name: 'glint_perform_action',
    description:
      'Invoke an accessibility action on an element, such as AXPress, AXShowMenu, AXIncrement or AXRaise. '
      + 'This works on background windows and menus without any pointer input, and is the most reliable way to press a button.',
    parameters: {
      element_token: { type: 'string', description: 'Element token from glint_snapshot.', required: true },
      action: { type: 'string', description: 'AX action name from the element\'s actions list.', required: true },
      window_id: { type: 'integer', description: 'Optional window id, used only to park the agent cursor.' },
    },
  },
  {
    name: 'glint_set_value',
    description: 'Set the accessibility value of an element directly, for text fields and sliders that expose a settable AXValue.',
    parameters: {
      element_token: { type: 'string', description: 'Element token.', required: true },
      value: { type: 'string', description: 'New value.', required: true },
    },
  },
  {
    name: 'glint_launch_app',
    description:
      'Launch or focus an app by name, bundle id or absolute path, WITHOUT bringing it to the foreground by default. '
      + 'Returns the new pid and its first windows so you can start operating immediately.',
    parameters: {
      app: { type: 'string', description: 'App name, bundle id, or absolute .app path.', required: true },
      activate: { type: 'boolean', description: 'Bring the app to the front. Default false.' },
    },
  },
  {
    name: 'glint_activate',
    description:
      'Bring a running app to the foreground, optionally. Most actions do not need this; prefer background delivery so the user is not interrupted. '
      + 'Use it only when an app genuinely ignores background input.',
    parameters: { pid: { type: 'integer', description: 'Process id of the app.', required: true } },
  },
  {
    name: 'glint_raise_window',
    description: 'Raise one window above its siblings using the accessibility AXRaise action, without activating the whole app.',
    parameters: { window_id: windowId },
  },
  {
    name: 'glint_cursor',
    description:
      'Show, hide or report the agent virtual cursor. The cursor is a click-through overlay: it never takes focus, never blocks clicks and is never captured in screenshots.',
    parameters: {
      enabled: { type: 'boolean', description: 'Show or hide the overlay. Omit to only read state.' },
    },
  },
  {
    name: 'glint_script',
    description:
      'Run a short multi-step computer-use script in ONE call instead of a chain of tool calls — the cheapest way to fill a form, page through a list, or wait for a window to settle. '
      + 'Each step is an ordinary helper call, so scope, approval, the badge and all guards still apply; the script stops at the first failing step and reports it. '
      + 'Syntax (line-oriented, # comments): snap [window_id] [settle=ms] [max=N] [depth=N] [query=text] [full=true]; click @N | token | x,y [button=right] [count=2] [mods=cmd,shift]; move @N | x,y; type [@N|token|x,y] "text"; key cmd+s [times=N]; hold shift [down=false]; scroll up|down|left|right [amount=N] [at=@N]; drag FROM TO; press @N [action=AXPress]; set @N value; shot [max=N] [path=file]; wait ms; log text. '
      + 'Blocks: repeat N { ... }, if changed { ... } else { ... }, break. '
      + '@N is element N of the latest snapshot taken INSIDE this script; a snap before it is required. '
      + 'The result transcript lists every step, any failure with a hint, released held keys, and the last snapshot tree (diff by default).',
    parameters: {
      code: { type: 'string', description: 'The script text, one statement per line.', required: true },
      window_id: { type: 'integer', description: 'Default window for statements when the script has not snapped yet.' },
      max_steps: { type: 'integer', description: 'Cap on executed steps. Default 80, hard cap 200.' },
      timeout_ms: { type: 'integer', description: 'Wall-clock budget for the whole script. Default 60000, hard cap 300000.' },
    },
  },
]
