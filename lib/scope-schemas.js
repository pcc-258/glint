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
    name: 'glint_access',
    description:
      'Inspect or change which applications the agent may operate. '
      + 'Access is granted per application by an explicit dialog the user confirms, and denials are remembered. '
      + 'Use action=list before asking the user anything, and action=revoke to hand control back.',
    parameters: {
      action: {
        type: 'string',
        enum: ['list', 'grant', 'revoke'],
        description: 'list = current grants, grant = ask the user now for one app, revoke = forget a grant.',
        required: true,
      },
      app: { type: 'string', description: 'App name or bundle id, for grant and revoke.' },
    },
  },
]
