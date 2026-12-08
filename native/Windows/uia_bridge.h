// Thin C bridge for UI Automation.
//
// Why a C layer exists at all: Swift on Windows ships WinSDK, which declares the
// C API surface (HWND, PostMessage, GDI, DWM). UI Automation is COM, spoken through
// IUIAutomation* interfaces, and those have no Swift binding in that module. Rather
// than pretend otherwise, the COM work lives in this C file and Swift sees four
// plain functions.
//
// The four functions are deliberately coarse. Walking a tree element by element
// across the language boundary would be both slow and unmaintainable, so the walk
// happens here and produces a flat, already-formatted description that Swift turns
// into its own element model.
//
// Build with the Windows toolchain (this file is compiled alongside the Swift
// sources; see scripts/build-windows.ps1).

#ifndef GLINT_UIA_BRIDGE_H
#define GLINT_UIA_BRIDGE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/// One element produced by a tree walk, in the bridge's own flat layout.
typedef struct {
    int32_t index;
    int32_t depth;
    int32_t parentIndex;
    int32_t enabled;
    int32_t focused;
    /// Control type name, e.g. "Button". UTF-8, owned by the walk buffer.
    char* role;
    /// Automation id, used as a subrole. UTF-8, owned by the walk buffer.
    char* subrole;
    /// Element's accessible name. UTF-8, owned by the walk buffer.
    char* name;
    /// Current value when a Value pattern exists, else empty.
    char* value;
    /// Comma-separated supported patterns, e.g. "Invoke,Toggle".
    char* actions;
    /// Bounding rectangle in physical pixels.
    int32_t left;
    int32_t top;
    int32_t right;
    int32_t bottom;
} GlintUiaElement;

/// Result of one walk. Free with glint_uia_free_result.
typedef struct {
    GlintUiaElement* elements;
    int32_t count;
    int32_t truncated;
} GlintUiaResult;

/// Walk a window's UI Automation tree.
///
/// @param hwnd         target window
/// @param maxElements  node budget; the walk stops there and sets `truncated`
/// @param maxDepth     traversal depth limit
/// @return 0 on success; non-zero is an HRESULT-derived failure code
int32_t glint_uia_walk(void* hwnd, int32_t maxElements, int32_t maxDepth,
                       GlintUiaResult* out);

/// Release the strings and array of a walk result.
void glint_uia_free_result(GlintUiaResult* result);

/// Invoke, toggle, select, expand/collapse, or scroll-into-view an element.
///
/// @param hwnd        window that owns the element
/// @param index       element index from the last walk of that window
/// @param action      case-insensitive action name
/// @return 0 on success, non-zero on failure
int32_t glint_uia_perform(void* hwnd, int32_t index, const char* action);

/// Set the Value pattern of an element.
int32_t glint_uia_set_value(void* hwnd, int32_t index, const char* value);

/// Report the descriptor of an element for error messages; caller frees the string.
char* glint_uia_describe(void* hwnd, int32_t index);

#ifdef __cplusplus
}
#endif

#endif // GLINT_UIA_BRIDGE_H
