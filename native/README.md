# The native helper

# Native helper protocol

`Glint.app` is a self-contained macOS process. It draws the pointer, holds the
approval dialogs, and performs every capture and input operation. Any host can
drive it — DSH is just the first one.

## Transport

A unix domain socket in the user's temporary directory:

```
$TMPDIR/dsh-computer-use-<uid>.sock
```

Permissions `0600`, so only the owning user can connect. Next to it, the helper
writes `<socket>.json` on startup:

```json
{
  "pid": 12345,
  "socket": "/var/folders/…/dsh-computer-use-501.sock",
  "bundle_id": "com.local.dsh.computer-use",
  "helper_path": "/Applications/Glint.app",
  "version": 1,
  "started_at": "2026-01-01T00:00:00Z"
}
```

Hosts should check that `pid` is alive before connecting: a stale socket file can
survive a crash.

Start the helper through LaunchServices, not by spawning it directly:

```bash
open -g -n --env DSH_CU_SOCKET=/tmp/my.sock /Applications/Glint.app --args --socket
```

`-g` keeps it in the background. This matters for permissions — see the note on
TCC below.

For development, `Glint --stdio` speaks the same protocol over stdin/stdout, but
then TCC attributes the grants to *your* process rather than to Glint.

## Framing

Newline-delimited JSON. One request per line, one response per line.

```json
{"id": 1, "method": "permissions", "params": {}}
{"id": 1, "ok": true, "result": {"accessibility": true, "screen_recording": true}}
```

Errors:

```json
{"id": 2, "ok": false, "error": {"code": "OUT_OF_SCOPE", "message": "…"}}
```

Actions are serialized: actions never interleave. Connections are served
concurrently (a second client is never starved by a host holding its connection
open), while the actions inside them queue behind one gate, so a status poll
does not have to open a second connection to be answered.

## Error codes

| Code | Meaning | What a host should do |
| --- | --- | --- |
| `PERMISSION_REQUIRED` | macOS Accessibility or Screen Recording is missing | prompt, then `request_permissions` |
| `APP_NOT_AUTHORIZED` | the user declined this app | stop; do not retry |
| `OUT_OF_SCOPE` | the target is outside the active scope | act inside the scope, or clear it |
| `NOT_FOUND` | window id or element token is stale | re-list windows / re-snapshot |
| `INVALID_ARGUMENT` | malformed request | fix the call |
| `CAPTURE_FAILED` | ScreenCaptureKit refused | check Screen Recording |
| `OPERATION_FAILED` | the action itself failed | read the message |

`NOT_FOUND` on an element token is expected and normal: tokens are bound to one
snapshot, and a newer snapshot of the same window invalidates the old ones.

## Coordinate spaces

Three, and conflating them is the most common source of bugs.

- **TG (top-left global points)** — window bounds, AX frames, and `CGEvent`
  locations. Origin is the top-left of the display whose AppKit origin is `(0,0)`,
  so a display above it yields negative `y`.
- **Screenshot pixels** — what click/drag/scroll `x,y` mean by default. Always the
  pixels of the window you captured, origin top-left. The screenshot response
  reports `pixel_width`, `pixel_height`, and `scale`.
- **AppKit (bottom-left)** — internal only, used for placing overlay windows.

Pass `relative: true` to use thousandths of the window rect, or `window_points: true`
to skip the pixel conversion.

## Methods

### Status

| Method | Notes |
| --- | --- |
| `permissions` | Accessibility, Screen Recording, session lock, helper pid |
| `request_permissions` | `which: "all" \| "accessibility" \| "screen-recording"`, optional `open_pane` |

### Discovery

| Method | Params |
| --- | --- |
| `list_apps` | `query`, `running_only` |
| `list_windows` | `pid`, `query`, `on_screen_only` |
| `snapshot` | `window_id`, `max_elements`, `max_depth`, `query`, `tree_format`, `since_previous`, `settle_ms` |
| `screenshot` | `window_id` or `display_id`, `max_dimension` |
| `zoom` | `window_id`, `x1 y1 x2 y2` |

`snapshot` returns a `snapshot_id`; element tokens are `<snapshot_id>:<index>`. Use
`tree_format: "markdown"` (default, compact), `"elements"` (structured), or `"both"`.

### Input

All of these require Accessibility, and an authorized target app.

| Method | Params |
| --- | --- |
| `click` / `double_click` / `right_click` | `window_id`, `element_token` or `x,y`, `relative`, `button`, `count`, `modifiers` |
| `mouse_move` | `window_id`, optional point |
| `drag` | `window_id`, `from_*`, `to_*`, `duration_ms` |
| `scroll` | `window_id`, point, `dx`/`dy` or `direction`+`amount` |
| `type_text` | `window_id`, `text`, optional `element_token` |
| `press_key` | `window_id` or `pid`, `key` as a chord like `cmd+shift+t` |
| `hold_key` | `window_id` or `pid`, `key`, `down` |

`type_text` with an `element_token` inserts through `AXSetAttribute(kAXSelectedText)`
— instant and unicode-safe. Without one it posts synthesized unicode key events.

`press_key` accepts `pid` instead of `window_id` because key events go to a process,
not a window: an app with no window open still receives `cmd+n`.

### Accessibility actions

| Method | Params |
| --- | --- |
| `perform_action` | `element_token`, `action` (e.g. `AXPress`) |
| `set_value` | `element_token`, `value` |

These work on background windows with no pointer input at all, and are the most
reliable way to press a button.

### Lifecycle

| Method | Params |
| --- | --- |
| `launch_app` | `app` (name, bundle id, or absolute path), `activate` |
| `activate` | `pid` |
| `raise_window` | `window_id` |

`launch_app` defaults to `activate: false` so starting an app does not interrupt the
user.

### Scope and access

| Method | Params |
| --- | --- |
| `scope` | `action: "app" \| "window" \| "clear"`, `app` or `window_id` |
| `scope_status` | — |
| `scope_windows` | scoped window list, or the full list when unscoped |
| `access_grant` | `app` or `level: "machine"` — records the grant on an explicit human call |
| `access_revoke` | `app` |

Grants live in `~/Library/Application Support/DSH Computer Use/access.json`, mode
`0600`. They are plain text on purpose: it is a list of apps an agent may drive, and
should be auditable.

### Appearance

| Method | Params |
| --- | --- |
| `cursor_state` | — |
| `cursor_set_enabled` | `enabled` |
| `cursor_theme` | `theme`, `image_path`, `scale`, `open_picker` |

Cursor preference persists in `cursor.json` beside `access.json`.

## The TCC note, in full

Accessibility and Screen Recording are TCC-protected. TCC records a grant against
the *responsible* process — the ancestor that launched it — not merely the process
asking.

So:

- Spawned by node → responsible process is node or the terminal → the user grants
  those permissions to the terminal, and **Glint never appears in System Settings**.
- Launched via `open` → the app is its own responsible process → the user sees
  "Glint" and grants it directly.

This is why the helper is an installed `.app` launched by LaunchServices, and why
`lib/helper-client.js` starts it with `open -g -n`.

The second half of the problem is signature stability. A grant is tied to a
designated requirement. For an ad-hoc signature the default requirement is the
cdhash, so every rebuild revokes the user's grants. Passing an explicit requirement
fixes it:

```bash
codesign --force --sign - \
  --identifier com.local.dsh.computer-use \
  --requirements '=designated => identifier "com.local.dsh.computer-use"' \
  Glint.app
```

No certificate, no keychain, no password prompt — and grants survive rebuilds.
