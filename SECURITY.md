# Security Policy

## What this software can do

Glint gives an AI agent the ability to see and operate macOS windows. That is a
large amount of authority, and it is worth being explicit about what an attacker
could do with it:

- **Read window contents.** Screenshots and accessibility trees expose whatever is
  on screen, including private messages and documents.
- **Act as the user.** Background clicks and keystrokes can send messages, change
  settings, or confirm dialogs in any application the user has approved.
- **Persist.** The helper is a long-lived background process that starts with
  LaunchServices and keeps running across plugin reloads.

## Built-in limits

These are load-bearing; changes to them are security changes:

- **Per-app approval.** `authorize_app` shows a modal dialog naming the application.
  Nothing reaches a window before a human confirms. Declining is remembered.
- **Scoped by default is opt-in.** A scope, once set, is enforced in the native
  layer (`ScopeRegistry`), and out-of-scope actions fail with `OUT_OF_SCOPE`.
- **Background-only input.** Input is posted with `CGEventPostToPid`, so the agent
  never takes over the user's physical pointer or keyboard focus.
- **A visible indicator.** Every window being operated shows a badge, and the agent
  pointer is always drawn at the action point. There is no silent operation.
- **Local socket only.** The control channel is a unix socket with `0600`
  permissions in the user's own temporary directory. It is not a network listener.
- **No credential handling.** The helper never reads the clipboard, keychain,
  passwords, or input fields it was not pointed at.

## Reporting a vulnerability

Please **do not** open a public issue for a security problem.

Report privately through GitHub:
<https://github.com/pcc-258/glint/security/advisories/new>

Include reproduction steps, the affected version (`git rev-parse HEAD`), and what
authority an attacker gains. Please allow reasonable time for a fix before
disclosing publicly.

## Out of scope

- Anything requiring the attacker to already control the user's login session.
- macOS TCC bypasses. The project does not attempt to defeat, spoof, or bypass
  permission checks, and reports of that behaviour being *possible* are not
  actionable — the design assumes the OS prompt is authoritative.
- Prompt-injection causing the agent to ask for excessive permissions. The approval
  dialog exists precisely so the human, not the model, makes that decision.

## Supported versions

The project is pre-1.0 and ships from `main`. Fixes land on `main`; there are no
maintained release branches yet.
