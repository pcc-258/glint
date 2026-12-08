// UI Automation bridge, implemented in C++.
//
// This is the only place in the project that speaks COM directly. Swift on
// Windows has no bound IUIAutomation interfaces, so the tree walk, pattern
// invocation and value setting live here behind a four-function C surface.
//
// Design notes:
//
//   * Elements are re-walked for every action rather than cached across calls. UIA
//     elements go stale when their window is rebuilt, and a stale element fails
//     silently in the worst way — it acts on a different control than the model
//     chose. A re-walk is cheap relative to the mistake it prevents.
//   * The walk is depth-first with an explicit stack and a hard node budget, so a
//     pathological custom control cannot hang the helper.
//   * Every COM call is checked; a failure mid-walk skips that element rather than
//     aborting the whole read, because partially answering is better than returning
//     nothing.

#include "uia_bridge.h"

#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <oleauto.h>
#include <uiautomation.h>

#include <algorithm>
#include <string>
#include <vector>

namespace {

/// Convert a BSTR to UTF-8, releasing it. Empty on null.
std::string takeBstr(BSTR value) {
    if (value == nullptr) return std::string();
    std::string result;
    int length = WideCharToMultiByte(CP_UTF8, 0, value, -1, nullptr, 0, nullptr, nullptr);
    if (length > 1) {
        result.resize(static_cast<size_t>(length - 1));
        WideCharToMultiByte(CP_UTF8, 0, value, -1, result.data(), length, nullptr, nullptr);
    }
    SysFreeString(value);
    return result;
}

/// Take a string produced by get_Current* and null it, so it is not freed twice.
std::string takeString(std::string& source) {
    std::string copy = source;
    source.clear();
    return copy;
}

std::string utf8FromWide(const wchar_t* text) {
    if (text == nullptr || text[0] == L'\0') return std::string();
    int length = WideCharToMultiByte(CP_UTF8, 0, text, -1, nullptr, 0, nullptr, nullptr);
    if (length <= 1) return std::string();
    std::string result(static_cast<size_t>(length - 1), '\0');
    WideCharToMultiByte(CP_UTF8, 0, text, -1, result.data(), length, nullptr, nullptr);
    return result;
}

/// Heap-allocated copy for the C boundary; Swift frees with free().
char* dupe(const std::string& text) {
    char* buffer = static_cast<char*>(malloc(text.size() + 1));
    if (buffer == nullptr) return nullptr;
    memcpy(buffer, text.c_str(), text.size() + 1);
    return buffer;
}

/// A single IUIAutomation for the process. Creating one starts the UIA client,
/// which is expensive enough that per-call creation would dominate the walk.
IUIAutomation* sharedAutomation() {
    static IUIAutomation* automation = nullptr;
    static bool initialised = false;
    if (!initialised) {
        initialised = true;
        // UIA needs COM on this thread. RPC_E_CHANGED_MODE means it was already
        // initialised with a different model, which is fine.
        HRESULT hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        if (FAILED(hr) && hr != RPC_E_CHANGED_MODE) {
            initialised = false;
            return nullptr;
        }
        if (FAILED(CoCreateInstance(__uuidof(CUIAutomation), nullptr, CLSCTX_INPROC_SERVER,
                                    __uuidof(IUIAutomation),
                                    reinterpret_cast<void**>(&automation))) ||
            automation == nullptr) {
            return nullptr;
        }
    }
    return automation;
}

std::string controlTypeName(long type) {
    switch (type) {
    case UIA_ButtonControlTypeId: return "Button";
    case UIA_EditControlTypeId: return "Edit";
    case UIA_TextControlTypeId: return "Text";
    case UIA_CheckBoxControlTypeId: return "CheckBox";
    case UIA_RadioButtonControlTypeId: return "RadioButton";
    case UIA_ComboBoxControlTypeId: return "ComboBox";
    case UIA_ListControlTypeId: return "List";
    case UIA_ListItemControlTypeId: return "ListItem";
    case UIA_MenuItemControlTypeId: return "MenuItem";
    case UIA_MenuControlTypeId: return "Menu";
    case UIA_TabItemControlTypeId: return "TabItem";
    case UIA_TabControlTypeId: return "Tab";
    case UIA_TreeControlTypeId: return "Tree";
    case UIA_TreeItemControlTypeId: return "TreeItem";
    case UIA_SliderControlTypeId: return "Slider";
    case UIA_ScrollBarControlTypeId: return "ScrollBar";
    case UIA_WindowControlTypeId: return "Window";
    case UIA_PaneControlTypeId: return "Pane";
    case UIA_ImageControlTypeId: return "Image";
    case UIA_DataGridControlTypeId: return "DataGrid";
    case UIA_DocumentControlTypeId: return "Document";
    default: return "Element";
    }
}

bool hasPattern(IUIAutomationElement* element, int patternId) {
    IUnknown* raw = nullptr;
    if (SUCCEEDED(element->GetCurrentPattern(static_cast<UIA_PATTERN_ID>(patternId), &raw))
        && raw != nullptr) {
        raw->Release();
        return true;
    }
    return false;
}

/// Describe one element. Any failing property is simply left empty: UIA throws
/// transiently for elements that disappear mid-walk, which is normal in a live app.
GlintUiaElement describeElement(IUIAutomationElement* element, int index, int depth,
                                int parentIndex) {
    GlintUiaElement entry{};
    entry.index = index;
    entry.depth = depth;
    entry.parentIndex = parentIndex;

    UIA_WindowControlTypeId;  // keep the header reference explicit for readers

    long controlType = 0;
    if (SUCCEEDED(element->get_CurrentControlType(&controlType))) {
        entry.role = dupe(controlTypeName(controlType));
    }

    UIA_AUTOMATION_ELEMENT_ID id = nullptr;
    element->get_CurrentAutomationId(&id);
    if (id != nullptr) {
        entry.subrole = dupe(takeBstr(id));
    }

    BSTR name = nullptr;
    if (SUCCEEDED(element->get_CurrentName(&name)) && name != nullptr) {
        entry.name = dupe(takeBstr(name));
    }

    VARIANT_BOOL enabled = VARIANT_TRUE;
    element->get_CurrentIsEnabled(&enabled);
    entry.enabled = (enabled == VARIANT_TRUE) ? 1 : 0;

    VARIANT_BOOL focused = VARIANT_FALSE;
    element->get_CurrentHasKeyboardFocus(&focused);
    entry.focused = (focused == VARIANT_TRUE) ? 1 : 0;

    RECT bounds{};
    if (SUCCEEDED(element->get_CurrentBoundingRectangle(&bounds))) {
        entry.left = bounds.left;
        entry.top = bounds.top;
        entry.right = bounds.right;
        entry.bottom = bounds.bottom;
    }

    // Value pattern: the only place an editable control's contents come from.
    IUnknown* valueRaw = nullptr;
    if (SUCCEEDED(element->GetCurrentPattern(UIA_ValuePatternId, &valueRaw)) && valueRaw) {
        IUIAutomationValuePattern* pattern = nullptr;
        if (SUCCEEDED(valueRaw->QueryInterface(__uuidof(IUIAutomationValuePattern),
                                                reinterpret_cast<void**>(&pattern)) && pattern)) {
            BSTR value = nullptr;
            if (SUCCEEDED(pattern->get_CurrentValue(&value)) && value != nullptr) {
                entry.value = dupe(takeBstr(value));
            }
            pattern->Release();
        }
        valueRaw->Release();
    }

    std::string actions;
    auto addAction = [&actions](const char* action) {
        if (!actions.empty()) actions += ",";
        actions += action;
    };
    if (hasPattern(element, UIA_InvokePatternId)) addAction("Invoke");
    if (hasPattern(element, UIA_TogglePatternId)) addAction("Toggle");
    if (hasPattern(element, UIA_SelectionItemPatternId)) addAction("Select");
    if (hasPattern(element, UIA_ExpandCollapsePatternId)) addAction("ExpandCollapse");
    if (hasPattern(element, UIA_ScrollItemPatternId)) addAction("ScrollIntoView");
    entry.actions = dupe(actions);

    return entry;
}

/// Find an element by index, walking the same order the read used.
///
/// Re-walking rather than caching is intentional: see the file header.
IUIAutomationElement* elementAtIndex(IUIAutomation* automation, HWND hwnd,
                                     int32_t wanted, int32_t maxElements, int32_t maxDepth) {
    IUIAutomationElement* root = nullptr;
    if (FAILED(automation->ElementFromHandle(hwnd, &root)) || root == nullptr) {
        return nullptr;
    }

    IUIAutomationTreeWalker* walker = nullptr;
    if (FAILED(automation->get_RawViewWalker(&walker)) || walker == nullptr) {
        root->Release();
        return nullptr;
    }

    struct Frame { IUIAutomationElement* element; int depth; };
    std::vector<Frame> stack;
    stack.push_back({root, 0});   // ownership transferred into the stack
    int index = 0;
    IUIAutomationElement* found = nullptr;

    while (!stack.empty()) {
        Frame frame = stack.back();
        stack.pop_back();
        if (frame.depth > maxDepth) {
            frame.element->Release();
            continue;
        }

        // A node counts as reported when it is interesting. The Swift side decides
        // what "interesting" means, so this bridge reports everything and lets the
        // caller filter — but the index must still advance in this exact order,
        // which is why indexing happens here and not there.
        if (index == wanted) {
            found = frame.element;   // ownership passes to the caller
            for (auto& remaining : stack) remaining.element->Release();
            walker->Release();
            return found;
        }
        index += 1;
        if (index >= maxElements) {
            frame.element->Release();
            break;
        }

        // Push children reversed so siblings pop in visual order.
        IUIAutomationElement* child = nullptr;
        walker->GetFirstChildElement(frame.element, &child);
        std::vector<IUIAutomationElement*> children;
        while (child != nullptr && children.size() < 400) {
            children.push_back(child);
            IUIAutomationElement* next = nullptr;
            walker->GetNextSiblingElement(child, &next);
            child = next;
        }
        for (auto it = children.rbegin(); it != children.rend(); ++it) {
            stack.push_back({*it, frame.depth + 1});
        }
        frame.element->Release();
    }

    walker->Release();
    return found;
}

}  // namespace

extern "C" {

int32_t glint_uia_walk(void* hwnd, int32_t maxElements, int32_t maxDepth,
                       GlintUiaResult* out) {
    if (out == nullptr || hwnd == nullptr) return E_INVALIDARG;
    out->elements = nullptr;
    out->count = 0;
    out->truncated = 0;

    IUIAutomation* automation = sharedAutomation();
    if (automation == nullptr) return E_FAIL;

    IUIAutomationElement* root = nullptr;
    if (FAILED(automation->ElementFromHandle(static_cast<HWND>(hwnd), &root)) || root == nullptr) {
        // An empty tree is a valid answer: the window exists but exposes nothing.
        return S_OK;
    }

    IUIAutomationTreeWalker* walker = nullptr;
    if (FAILED(automation->get_RawViewWalker(&walker)) || walker == nullptr) {
        root->Release();
        return E_FAIL;
    }

    std::vector<GlintUiaElement> elements;
    elements.reserve(static_cast<size_t>(std::min(maxElements, 512));

    struct Frame { IUIAutomationElement* element; int depth; int parent; };
    std::vector<Frame> stack;
    stack.push_back({root, 0, -1});
    int nextIndex = 0;

    while (!stack.empty()) {
        Frame frame = stack.back();
        stack.pop_back();
        if (frame.depth > maxDepth || nextIndex >= maxElements) {
            if (nextIndex >= maxElements) out->truncated = 1;
            frame.element->Release();
            continue;
        }

        elements.push_back(describeElement(frame.element, nextIndex, frame.depth, frame.parent));
        int thisIndex = nextIndex;
        nextIndex += 1;

        IUIAutomationElement* child = nullptr;
        walker->GetFirstChildElement(frame.element, &child);
        std::vector<IUIAutomationElement*> children;
        while (child != nullptr && children.size() < 400) {
            children.push_back(child);
            IUIAutomationElement* next = nullptr;
            walker->GetNextSiblingElement(child, &next);
            child = next;
        }
        for (auto it = children.rbegin(); it != children.rend(); ++it) {
            stack.push_back({*it, frame.depth + 1, thisIndex});
        }
        frame.element->Release();
    }

    walker->Release();

    if (elements.empty()) {
        return S_OK;
    }
    out->elements = static_cast<GlintUiaElement*>(
        malloc(sizeof(GlintUiaElement) * elements.size()));
    if (out->elements == nullptr) return E_OUTOFMEMORY;
    memcpy(out->elements, elements.data(), sizeof(GlintUiaElement) * elements.size());
    out->count = static_cast<int32_t>(elements.size());
    return S_OK;
}

void glint_uia_free_result(GlintUiaResult* result) {
    if (result == nullptr) return;
    for (int32_t i = 0; i < result->count; ++i) {
        GlintUiaElement& element = result->elements[i];
        free(element.role);
        free(element.subrole);
        free(element.name);
        free(element.value);
        free(element.actions);
    }
    free(result->elements);
    result->elements = nullptr;
    result->count = 0;
}

int32_t glint_uia_perform(void* hwnd, int32_t index, const char* action) {
    if (hwnd == nullptr || action == nullptr) return E_INVALIDARG;
    IUIAutomation* automation = sharedAutomation();
    if (automation == nullptr) return E_FAIL;

    IUIAutomationElement* element =
        elementAtIndex(automation, static_cast<HWND>(hwnd), index, 4000, 64);
    if (element == nullptr) return E_NOTFOUND;

    std::string name(action);
    std::transform(name.begin(), name.end(), name.begin(),
                   [](unsigned char c) { return static_cast<char>(std::tolower(c)); });

    HRESULT result = E_NOTIMPL;
    IUnknown* raw = nullptr;

    if (name == "invoke" || name == "press") {
        if (SUCCEEDED(element->GetCurrentPattern(UIA_InvokePatternId, &raw)) && raw) {
            IUIAutomationInvokePattern* pattern = nullptr;
            if (SUCCEEDED(raw->QueryInterface(__uuidof(IUIAutomationInvokePattern),
                                              reinterpret_cast<void**>(&pattern)) && pattern)) {
                result = pattern->Invoke();
                pattern->Release();
            }
            raw->Release();
        }
    } else if (name == "toggle") {
        if (SUCCEEDED(element->GetCurrentPattern(UIA_TogglePatternId, &raw)) && raw) {
            IUIAutomationTogglePattern* pattern = nullptr;
            if (SUCCEEDED(raw->QueryInterface(__uuidof(IUIAutomationTogglePattern),
                                              reinterpret_cast<void**>(&pattern)) && pattern)) {
                result = pattern->Toggle();
                pattern->Release();
            }
            raw->Release();
        }
    } else if (name == "select") {
        if (SUCCEEDED(element->GetCurrentPattern(UIA_SelectionItemPatternId, &raw)) && raw) {
            IUIAutomationSelectionItemPattern* pattern = nullptr;
            if (SUCCEEDED(raw->QueryInterface(__uuidof(IUIAutomationSelectionItemPattern),
                                              reinterpret_cast<void**>(&pattern)) && pattern)) {
                result = pattern->Select();
                pattern->Release();
            }
            raw->Release();
        }
    } else if (name == "expand" || name == "collapse" || name == "expandcollapse") {
        if (SUCCEEDED(element->GetCurrentPattern(UIA_ExpandCollapsePatternId, &raw)) && raw) {
            IUIAutomationExpandCollapsePattern* pattern = nullptr;
            if (SUCCEEDED(raw->QueryInterface(__uuidof(IUIAutomationExpandCollapsePattern),
                                              reinterpret_cast<void**>(&pattern)) && pattern)) {
                result = (name == "collapse") ? pattern->Collapse() : pattern->Expand();
                pattern->Release();
            }
            raw->Release();
        }
    } else if (name == "scrollintoview") {
        if (SUCCEEDED(element->GetCurrentPattern(UIA_ScrollItemPatternId, &raw)) && raw) {
            IUIAutomationScrollItemPattern* pattern = nullptr;
            if (SUCCEEDED(raw->QueryInterface(__uuidof(IUIAutomationScrollItemPattern),
                                              reinterpret_cast<void**>(&pattern)) && pattern)) {
                result = pattern->ScrollIntoView();
                pattern->Release();
            }
            raw->Release();
        }
    } else {
        result = E_INVALIDARG;
    }

    element->Release();
    return static_cast<int32_t>(result);
}

int32_t glint_uia_set_value(void* hwnd, int32_t index, const char* value) {
    if (hwnd == nullptr || value == nullptr) return E_INVALIDARG;
    IUIAutomation* automation = sharedAutomation();
    if (automation == nullptr) return E_FAIL;

    IUIAutomationElement* element =
        elementAtIndex(automation, static_cast<HWND>(hwnd), index, 4000, 64);
    if (element == nullptr) return E_NOTFOUND;

    IUnknown* raw = nullptr;
    HRESULT result = E_NOTIMPL;
    if (SUCCEEDED(element->GetCurrentPattern(UIA_ValuePatternId, &raw)) && raw) {
        IUIAutomationValuePattern* pattern = nullptr;
        if (SUCCEEDED(raw->QueryInterface(__uuidof(IUIAutomationValuePattern),
                                          reinterpret_cast<void**>(&pattern)) && pattern)) {
            // UIA takes a BSTR, so the UTF-8 input is widened first.
            int length = MultiByteToWideChar(CP_UTF8, 0, value, -1, nullptr, 0);
            std::wstring wide(static_cast<size_t>(length), L'\0');
            MultiByteToWideChar(CP_UTF8, 0, value, -1, wide.data(), length);
            result = pattern->SetValue(wide.data());
            pattern->Release();
        }
        raw->Release();
    }
    element->Release();
    return static_cast<int32_t>(result);
}

char* glint_uia_describe(void* hwnd, int32_t index) {
    if (hwnd == nullptr) return dupe("");
    IUIAutomation* automation = sharedAutomation();
    if (automation == nullptr) return dupe("");
    IUIAutomationElement* element =
        elementAtIndex(automation, static_cast<HWND>(hwnd), index, 4000, 64);
    if (element == nullptr) return dupe("");

    GlintUiaElement description = describeElement(element, index, 0, -1);
    std::string text = std::string(description.role ? description.role : "")
        + " \"" + (description.name ? description.name : "") + "\"";
    free(description.role);
    free(description.subrole);
    free(description.name);
    free(description.value);
    free(description.actions);
    element->Release();
    return dupe(text);
}

}  // extern "C"
