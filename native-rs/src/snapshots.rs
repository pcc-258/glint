//! Live snapshots and element tokens.
//!
//! A token looks like `s000007:12`: the snapshot it came from, then the element's
//! index. Tokens expire as soon as that window is snapshotted again, because an AX
//! element from a previous tree read may point at a control that has moved. Acting
//! on a stale token is the one failure mode that silently touches the wrong thing,
//! so it is refused rather than repaired.

use crate::platform::Element;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// One read of one window.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub id: String,
    pub pid: i32,
    pub window_id: i64,
    pub window_title: String,
    pub window_x: f64,
    pub window_y: f64,
    pub window_width: f64,
    pub window_height: f64,
    pub elements: Vec<Element>,
    pub truncated: bool,
    /// The depth cap the tree was walked with. A live re-verify must use the
    /// same cap, or the same element could land on a different reported index.
    pub max_depth: usize,
    /// The element list of the snapshot this one replaced for the same window.
    ///
    /// Kept so the next read can be rendered as a diff against it, which is what
    /// keeps a model's context small when a window only changes a line or two.
    /// `None` on the first read of a window.
    pub previous: Option<Vec<Element>>,
}

impl Snapshot {
    pub fn token(&self, index: usize) -> String {
        format!("{}:{}", self.id, index)
    }

    pub fn find(&self, index: usize) -> Option<&Element> {
        self.elements.iter().find(|element| element.index == index)
    }
}

#[derive(Default)]
pub struct SnapshotStore {
    state: Mutex<StoreState>,
}

#[derive(Default)]
struct StoreState {
    by_window: BTreeMap<(i32, i64), Snapshot>,
    by_id: BTreeMap<String, Snapshot>,
    /// The last *unfiltered* element list per window: the only fair baseline
    /// for a diff. A `query`-filtered snapshot is kept for tokens but must not
    /// replace this, or the next full read would report every hidden row as
    /// added.
    baseline: BTreeMap<(i32, i64), Vec<Element>>,
    sequence: u64,
    last_invalidated: Vec<String>,
}

impl SnapshotStore {
    pub fn new() -> SnapshotStore {
        SnapshotStore::default()
    }

    /// Reserve the next snapshot id.
    pub fn next_id(&self) -> String {
        let mut state = self.state.lock().unwrap();
        state.sequence += 1;
        format!("s{:06}", state.sequence)
    }

    /// Store a snapshot, invalidating whatever tree was held for that window.
    ///
    /// Returns the previous *unfiltered* element list for the window (the diff
    /// baseline), if any. `unfiltered` says whether this snapshot is the whole
    /// window tree: only an unfiltered read may become the next diff baseline.
    /// Also leaves only the latest snapshot per window alive: an older tree is
    /// exactly what makes a token point at a control that has moved.
    pub fn put(&self, snapshot: Snapshot, unfiltered: bool) -> Option<Vec<Element>> {
        let mut state = self.state.lock().unwrap();
        let key = (snapshot.pid, snapshot.window_id);
        let mut invalidated = Vec::new();
        if let Some(previous) = state.by_window.get(&key) {
            let previous_id = previous.id.clone();
            invalidated.push(previous_id.clone());
            state.by_id.remove(&previous_id);
        }
        let replaced = if unfiltered {
            state.baseline.insert(key, snapshot.elements.clone())
        } else {
            None
        };
        state.by_id.insert(snapshot.id.clone(), snapshot.clone());
        state.by_window.insert(key, snapshot);
        state.last_invalidated = invalidated;
        replaced
    }

    pub fn last_invalidated(&self) -> Vec<String> {
        self.state.lock().unwrap().last_invalidated.clone()
    }

    /// Which process and window a snapshot token belongs to.
    ///
    /// Element tokens are handed out by snapshots, so they are the one place where
    /// the target process is known without re-reading the window list.
    pub fn owner(&self, snapshot_id: &str) -> Option<(i32, i64)> {
        let state = self.state.lock().unwrap();
        state.by_id.get(snapshot_id).map(|s| (s.pid, s.window_id))
    }

    /// Resolve `s000007:12` into its element, optionally verifying that the
    /// snapshot belongs to the pid and window the caller is acting on.
    pub fn resolve(&self, token: &str, pid: Option<i32>, window_id: Option<i64>) -> Option<Element> {
        self.resolve_in(token, pid, window_id).map(|(element, _)| element)
    }

    /// Like `resolve`, and also reports the depth cap the snapshot was walked
    /// with, so a live re-verify of the element reproduces the same index.
    pub fn resolve_in(&self, token: &str, pid: Option<i32>, window_id: Option<i64>)
        -> Option<(Element, usize)> {
        let (snapshot_id, index) = split_token(token)?;
        let state = self.state.lock().unwrap();
        let snapshot = state.by_id.get(snapshot_id)?;
        if let Some(pid) = pid {
            if snapshot.pid != pid {
                return None;
            }
        }
        if let Some(window_id) = window_id {
            if snapshot.window_id != window_id {
                return None;
            }
        }
        snapshot.find(index).cloned().map(|element| (element, snapshot.max_depth))
    }

    pub fn get(&self, snapshot_id: &str) -> Option<Snapshot> {
        self.state.lock().unwrap().by_id.get(snapshot_id).cloned()
    }
}

/// Split `s000007:12` into its two halves.
pub fn split_token(token: &str) -> Option<(&str, usize)> {
    let (snapshot_id, index) = token.split_once(':')?;
    if snapshot_id.is_empty() {
        return None;
    }
    let index = index.parse().ok()?;
    Some((snapshot_id, index))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(index: usize) -> Element {
        Element {
            index,
            role: "AXButton".into(),
            subrole: String::new(),
            role_description: String::new(),
            label: format!("button {index}"),
            value: String::new(),
            actions: vec!["AXPress".into()],
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
            enabled: true,
            focused: false,
            depth: 1,
            parent_index: 0,
        }
    }

    fn snapshot(id: &str, pid: i32, window_id: i64, count: usize) -> Snapshot {
        Snapshot {
            id: id.into(),
            pid,
            window_id,
            window_title: "w".into(),
            window_x: 0.0,
            window_y: 0.0,
            window_width: 100.0,
            window_height: 100.0,
            elements: (0..count).map(element).collect(),
            truncated: false,
            max_depth: 25,
            previous: None,
        }
    }

    #[test]
    fn tokens_round_trip() {
        assert_eq!(split_token("s000007:12"), Some(("s000007", 12)));
        assert_eq!(split_token("nonsense"), None);
        assert_eq!(split_token(":3"), None);
        assert_eq!(split_token("s1:x"), None);
    }

    #[test]
    fn a_new_snapshot_invalidates_the_old_tokens() {
        let store = SnapshotStore::new();
        assert!(store.put(snapshot("s000001", 7, 42, 3), true).is_none());
        assert!(store.resolve("s000001:2", Some(7), Some(42)).is_some());

        let replaced = store.put(snapshot("s000002", 7, 42, 3), true);
        assert!(replaced.is_some(), "the previous elements come back for diffing");
        assert_eq!(store.last_invalidated(), vec!["s000001".to_string()]);
        assert!(store.resolve("s000001:2", None, None).is_none());
        assert!(store.resolve("s000002:2", Some(7), Some(42)).is_some());
    }

    #[test]
    fn resolve_in_reports_the_snapshot_depth_cap() {
        let store = SnapshotStore::new();
        let mut snap = snapshot("s000001", 7, 42, 3);
        snap.max_depth = 12;
        store.put(snap, true);
        let (element, depth) = store.resolve_in("s000001:1", Some(7), Some(42)).unwrap();
        assert_eq!(element.index, 1);
        assert_eq!(depth, 12);
        assert!(store.resolve_in("s000001:1", Some(7), Some(99)).is_none());
    }

    #[test]
    fn a_filtered_snapshot_does_not_replace_the_diff_baseline() {
        let store = SnapshotStore::new();
        store.put(snapshot("s000001", 7, 42, 5), true);
        // A query-filtered read: kept for tokens, but the baseline is the full tree.
        let filtered = snapshot("s000002", 7, 42, 2);
        assert!(store.put(filtered, false).is_none(), "filtered reads never yield a diff baseline");
        // The next unfiltered read still diffs against the full s000001 tree.
        let next = store.put(snapshot("s000003", 7, 42, 5), true);
        assert_eq!(next.unwrap().len(), 5, "baseline was the full tree, not the 2 filtered rows");
    }

    #[test]
    fn a_token_for_another_window_is_refused() {
        let store = SnapshotStore::new();
        store.put(snapshot("s000001", 7, 42, 3), true);
        assert!(store.resolve("s000001:2", Some(7), Some(43)).is_none());
        assert!(store.resolve("s000001:2", Some(8), None).is_none());
    }
}
