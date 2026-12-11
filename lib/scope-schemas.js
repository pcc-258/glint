/**
 * Scope and access-control tool schemas.
 *
 * These are separate from the action tools on purpose. Granting access and
 * narrowing scope are decisions about the whole session, not parameters of one
 * click, so the model states them once and the user can see exactly what was
 * decided.
 */

export const accessTools = [
  {
    name: 'glint_scope',
    description:
      'Limit computer use to one application or one window, or clear the limit. '
      + 'A scope is enforced natively: any action on a window outside it is refused with OUT_OF_SCOPE, not silently allowed. '
      + 'Prefer setting a scope before operating: it keeps you on the right surface, keeps screenshots and accessibility trees small, '
      + 'and makes it obvious to the user what you are touching. First use of an app shows the user an approval dialog.',
    parameters: {
      action: {
        type: 'string',
        enum: ['app', 'window', 'clear', 'status'],
        description: 'app = limit to one application, window = limit to one window, clear = remove the limit, status = report only.',
        required: true,
      },
      app: { type: 'string', description: 'App name, bundle id, or a unique fragment of either. Used with action=app.' },
      window_id: { type: 'integer', description: 'Window id. Used with action=window.' },
    },
  },
  {
    name: 'glint_scope_windows',
    description:
      'List the windows that are inside the active scope, and only those. '
      + 'With a scope set this is the cheap listing: it returns the one or two windows you may '
      + 'actually touch instead of the whole desktop, which keeps windows and accessibility '
      + 'trees small. With no scope it behaves exactly like glint_list_windows.',
    parameters: {
      query: { type: 'string', description: 'Optional case-insensitive filter on window title or app name.' },
    },
  },
  {
    name: 'glint_access',
    description:
      'Inspect or change what the agent is authorized to operate. Three tiers: nothing authorized, one application, or the whole machine. '
      + 'Each tier is granted by a dialog the user confirms; denials are remembered so you do not re-ask. '
      + 'action=list shows the current tier and per-app grants. '
      + 'Use level=machine to ask once for every application, which stops the prompts entirely. '
      + 'Use action=revoke with app for one app, or level=all to withdraw everything.',
    parameters: {
      action: {
        type: 'string',
        enum: ['list', 'grant', 'revoke'],
        description: 'list = current state, grant = ask the user now, revoke = withdraw authority.',
        required: true,
      },
      app: { type: 'string', description: 'App name or bundle id, for a per-app grant or revoke.' },
      level: {
        type: 'string',
        enum: ['app', 'machine', 'all'],
        description:
          'app = one application (default). machine = every application, granted once. all = revoke everything (with action=revoke).',
      },
    },
  },
]
