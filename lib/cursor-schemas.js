/**
 * Cursor appearance tools.
 *
 * The pointer is the most opinionated part of the UI, so its look is a setting,
 * not a constant. These tools let the user (through the model) swap the glyph
 * live, use their own PNG, or open a file picker — no rebuild, no reload.
 */

export const cursorThemeTools = [
  {
    name: 'glint_cursor_theme',
    description:
      'Change the AI pointer\'s appearance, live. '
      + 'Built-in themes: arrow, outline, dot, ring, crosshair. '
      + 'Use theme:"image" with image_path for your own PNG, or open_picker:true to choose a file through a native dialog. '
      + 'The choice is saved and survives restarts. Call with no arguments to see the active theme and where the config lives.',
    parameters: {
      theme: {
        type: 'string',
        enum: ['arrow', 'outline', 'dot', 'ring', 'crosshair', 'image'],
        description: 'Built-in theme name, or "image" for a custom PNG.',
      },
      image_path: {
        type: 'string',
        description: 'Absolute path to a PNG, used with theme:"image".',
      },
      scale: {
        type: 'number',
        description: 'Size multiplier from 0.5 to 4. Default 1.',
      },
      open_picker: {
        type: 'boolean',
        description: 'Open a native file dialog to pick a custom cursor image.',
      },
      action: {
        type: 'string',
        enum: ['status', 'list', 'preview'],
        description: 'status/list report the current theme; preview opens the picker.',
      },
    },
  },
]
