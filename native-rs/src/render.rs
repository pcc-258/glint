//! Rendering a snapshot for the model.
//!
//! Two shapes: compact markdown, which is what the model reads, and a machine-
//! readable element array for hosts that want to filter in code. The markdown is
//! deliberately terse — one row per element, indented by reported parent — because
//! this text is paid for on every glance at a window.

use crate::snapshots::{Snapshot, split_token};

/// Render one snapshot as compact markdown.
pub fn render_markdown(snapshot: &Snapshot, query: Option<&str>) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "# window {} \"{}\" pid={}",
        snapshot.window_id, snapshot.window_title, snapshot.pid
    ));
    lines.push(format!(
        "window_frame x={} y={} w={} h={}  (top-left global points)",
        snapshot.window_x as i64, snapshot.window_y as i64,
        snapshot.window_width as i64, snapshot.window_height as i64,
    ));
    lines.push(format!("snapshot_id={}", snapshot.id));
    lines.push(String::new());

    // Indentation follows the reported parent chain, not raw AX depth: skipped rows
    // would otherwise leave a visual gap that misleads the model.
    let mut display_depth: Vec<Option<usize>> = Vec::new();
    for element in &snapshot.elements {
        let level = match element.parent_index {
            parent if parent >= 0 => {
                let parent = parent as usize;
                match display_depth.get(parent).copied().flatten() {
                    Some(depth) => depth + 1,
                    None => 1,
                }
            }
            _ => 0,
        };
        display_depth.push(Some(level));

        let indent = "  ".repeat(level.min(12));
        let mut parts = vec![format!("[{}]", element.index)];
        let role = if element.role.is_empty() { "AXUnknown" } else { &element.role };
        parts.push(role.to_string());
        if !element.role_description.is_empty() && element.role_description != role {
            parts.push(format!("({})", element.role_description));
        }
        if !element.label.is_empty() {
            let flattened = element.label.replace('\n', " ");
            let trimmed = if flattened.chars().count() > 120 {
                let kept: String = flattened.chars().take(120).collect();
                format!("{kept}…")
            } else {
                flattened
            };
            parts.push(format!("\"{trimmed}\""));
        }
        if !element.actions.is_empty() {
            parts.push(format!(
                "actions={}",
                element.actions.iter().take(8).cloned().collect::<Vec<_>>().join(",")
            ));
        }
        if !element.enabled {
            parts.push("disabled".into());
        }
        if element.focused {
            parts.push("FOCUSED".into());
        }
        if element.width > 0.0 && element.height > 0.0 {
            parts.push(format!(
                "frame=[{}, {}, {}, {}]",
                element.x as i64, element.y as i64, element.width as i64, element.height as i64,
            ));
        }
        lines.push(format!("{indent}{}", parts.join(" ")));
    }

    if snapshot.truncated {
        lines.push(String::new());
        lines.push(format!(
            "Tree truncated at max_elements={}. Raise max_elements or pass query.",
            snapshot.elements.len()
        ));
    }
    if let Some(query) = query {
        if !query.is_empty() {
            lines.push(String::new());
            lines.push(format!("(filtered by query \"{query}\")"));
        }
    }
    lines.join("\n")
}

/// Render the machine-readable element array.
pub fn render_elements(snapshot: &Snapshot) -> Vec<serde_json::Value> {
    snapshot
        .elements
        .iter()
        .map(|element| crate::platform::element_to_json(element, &snapshot.id))
        .collect()
}

/// A token is displayed in errors with its half trimmed so the message stays short.
pub fn describe_token(token: &str) -> String {
    match split_token(token) {
        Some((snapshot_id, index)) => format!("{snapshot_id}:{index}"),
        None => token.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Element;

    fn snapshot() -> Snapshot {
        let mut elements = Vec::new();
        for (index, parent, label) in [(0usize, -1i64, ""), (1, 0, "OK"), (2, 1, "inner")] {
            elements.push(Element {
                index,
                role: if index == 0 { "AXWindow".into() } else { "AXButton".into() },
                subrole: String::new(),
                role_description: String::new(),
                label: label.into(),
                value: String::new(),
                actions: if index == 0 { vec![] } else { vec!["AXPress".into()] },
                x: 10.0,
                y: 10.0,
                width: 20.0,
                height: 20.0,
                enabled: true,
                focused: index == 2,
                depth: index,
                parent_index: parent,
            });
        }
        Snapshot {
            id: "s000001".into(),
            pid: 7,
            window_id: 42,
            window_title: "Doc".into(),
            window_x: 100.0,
            window_y: 200.0,
            window_width: 800.0,
            window_height: 600.0,
            elements,
            truncated: false,
        }
    }

    #[test]
    fn markdown_is_indented_by_reported_parent() {
        let text = render_markdown(&snapshot(), None);
        assert!(text.contains("# window 42 \"Doc\" pid=7"));
        assert!(text.contains("[0] AXWindow"));
        assert!(text.contains("  [1] AXButton \"OK\" actions=AXPress"));
        assert!(text.contains("    [2] AXButton \"inner\" actions=AXPress FOCUSED"));
    }

    #[test]
    fn long_labels_are_trimmed() {
        let mut snapshot = snapshot();
        snapshot.elements[1].label = "x".repeat(200);
        let text = render_markdown(&snapshot, None);
        assert!(text.contains("…"), "expected a trimmed label");
        assert!(!text.contains(&"x".repeat(130)));
    }

    #[test]
    fn truncation_is_stated_in_the_text_not_implied() {
        let mut snapshot = snapshot();
        snapshot.truncated = true;
        let text = render_markdown(&snapshot, None);
        assert!(text.contains("Tree truncated"));
    }
}
