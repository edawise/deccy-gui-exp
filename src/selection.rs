//! Pure multi-node selection state machine for the graph pane (Stage B1).
//!
//! This module is deliberately UI-free. The graph's primary/focused node stays in
//! `AppState`; the extra selected nodes and the shift-range anchor live
//! alongside it. `AppState` adapts its visible store order into the `order` slice
//! each operation takes: `model.order` filtered to ids that are real nodes in
//! `model.nodes` (never ghosts or unknown ids) and, while `hide_connectors` is on,
//! omitting connector nodes. Any id not present in `order` is ineligible and must
//! be ignored by every operation.
//!
//! Pinned semantics:
//! - `select_only(id, order)` replaces the whole selection with `id` and makes
//!   `id` the anchor. It clears extras. An ineligible id is a no-op.
//! - `toggle(id, order)` adds/removes `id`. Adding an unselected id makes it the
//!   primary and keeps the old primary as an extra. Removing the primary promotes
//!   the earliest remaining selected extra in `order` (or clears everything when
//!   none remains); removing a non-primary extra leaves the primary alone. Toggle
//!   never moves an existing anchor; it sets the anchor to `id` only when no
//!   anchor exists. An ineligible id is a no-op.
//! - `extend(id, order)` takes the inclusive range in `order` from the anchor to
//!   `id` (or just `id` when there is no anchor in `order`) and unions it with the
//!   current selection. The clicked id becomes primary (the old primary stays as
//!   an extra); the anchor is not moved by shift-extension. An ineligible id is a
//!   no-op.
//! - `retain(order)` keeps only selected ids still present in `order`. If the
//!   primary vanished, it promotes the earliest remaining selected id in `order`;
//!   if none remains the whole selection (primary, extras and anchor) clears.
//! - `drop_extras()` keeps only the primary (used when entering diff mode).
//! - `clear()` drops primary, extras and anchor.
//! - `ids_in_order(order)` returns every selected id in stable `order`, appending
//!   any selected id missing from `order` in sorted order so it is never lost.
//!
//! Invariant: `extras` never contains the primary, and extras never exist without
//! a primary.

#![allow(dead_code)]

use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Selection {
    pub(crate) primary: Option<String>,
    pub(crate) extras: BTreeSet<String>,
    pub(crate) anchor: Option<String>,
}

impl Selection {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn primary(&self) -> Option<&str> {
        self.primary.as_deref()
    }

    pub(crate) fn extras(&self) -> &BTreeSet<String> {
        &self.extras
    }

    pub(crate) fn anchor(&self) -> Option<&str> {
        self.anchor.as_deref()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.primary.is_none() && self.extras.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        usize::from(self.primary.is_some()) + self.extras.len()
    }

    pub(crate) fn contains(&self, id: &str) -> bool {
        self.primary.as_deref() == Some(id) || self.extras.contains(id)
    }

    /// Selected ids in stable `order`; selected ids absent from `order` follow in
    /// sorted order so callers never silently lose one.
    pub(crate) fn ids_in_order(&self, order: &[String]) -> Vec<String> {
        let mut result = Vec::new();
        let mut seen = BTreeSet::new();
        for id in order {
            if self.contains(id) && seen.insert(id.clone()) {
                result.push(id.clone());
            }
        }
        let mut missing = BTreeSet::new();
        if let Some(primary) = &self.primary {
            if !seen.contains(primary) {
                missing.insert(primary.clone());
            }
        }
        for extra in &self.extras {
            if !seen.contains(extra) {
                missing.insert(extra.clone());
            }
        }
        result.extend(missing);
        result
    }

    pub(crate) fn select_only(&mut self, id: &str, order: &[String]) {
        if !order.iter().any(|item| item == id) {
            return;
        }
        self.primary = Some(id.to_string());
        self.extras.clear();
        self.anchor = Some(id.to_string());
    }

    pub(crate) fn toggle(&mut self, id: &str, order: &[String]) {
        if !order.iter().any(|item| item == id) {
            return;
        }
        if self.contains(id) {
            if self.primary.as_deref() != Some(id) {
                // Removing an extra leaves the primary and anchor alone.
                self.extras.remove(id);
                return;
            }
            // Removing the primary promotes the earliest remaining selected id in
            // store order; if none remains the whole selection clears.
            self.primary = None;
            if let Some(next) = order
                .iter()
                .find(|candidate| self.extras.contains(*candidate))
                .cloned()
            {
                self.extras.remove(&next);
                self.primary = Some(next);
            } else if let Some(next) = self.extras.iter().next().cloned() {
                // An extra absent from `order` is still selected; keep the invariant.
                self.extras.remove(&next);
                self.primary = Some(next);
            } else {
                self.clear();
            }
        } else {
            if self.anchor.is_none() {
                self.anchor = Some(id.to_string());
            }
            if let Some(previous) = self.primary.replace(id.to_string()) {
                if previous != id {
                    self.extras.insert(previous);
                }
            }
            self.extras.remove(id);
        }
    }

    pub(crate) fn extend(&mut self, id: &str, order: &[String]) {
        let Some(id_index) = order.iter().position(|item| item == id) else {
            return;
        };
        let mut selected = BTreeSet::new();
        if let Some(primary) = &self.primary {
            selected.insert(primary.clone());
        }
        selected.extend(self.extras.iter().cloned());
        let anchor_index = self
            .anchor
            .as_ref()
            .and_then(|anchor| order.iter().position(|item| item == anchor));
        if let Some(anchor_index) = anchor_index {
            let (start, end) = if anchor_index <= id_index {
                (anchor_index, id_index)
            } else {
                (id_index, anchor_index)
            };
            for item in &order[start..=end] {
                selected.insert(item.clone());
            }
        } else {
            selected.insert(id.to_string());
        }
        self.primary = Some(id.to_string());
        selected.remove(id);
        self.extras = selected;
    }

    /// Add every eligible id in `ids` to the current selection without changing
    /// an existing primary or anchor. When there is no primary, the first added
    /// eligible id in stable `order` becomes both primary and anchor. Ineligible
    /// ids (absent from `order`) are ignored.
    pub(crate) fn add_many(&mut self, ids: &[String], order: &[String]) {
        let wanted: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
        let eligible: Vec<String> = order
            .iter()
            .filter(|id| wanted.contains(id.as_str()))
            .cloned()
            .collect();
        if eligible.is_empty() {
            return;
        }
        if self.primary.is_none() {
            let first = eligible[0].clone();
            self.primary = Some(first.clone());
            self.anchor = Some(first);
        }
        let primary = self.primary.clone();
        for id in eligible {
            if primary.as_deref() != Some(id.as_str()) {
                self.extras.insert(id);
            }
        }
        if let Some(primary) = &self.primary {
            self.extras.remove(primary);
        }
    }

    pub(crate) fn retain(&mut self, order: &[String]) {
        let allowed: BTreeSet<&String> = order.iter().collect();
        let mut remaining = BTreeSet::new();
        if let Some(primary) = &self.primary {
            if allowed.contains(primary) {
                remaining.insert(primary.clone());
            }
        }
        for extra in &self.extras {
            if allowed.contains(extra) {
                remaining.insert(extra.clone());
            }
        }
        let primary_survives = self
            .primary
            .as_ref()
            .is_some_and(|primary| allowed.contains(primary));
        if primary_survives {
            let primary = self.primary.clone().expect("primary survives");
            remaining.remove(&primary);
            self.extras = remaining;
            if self
                .anchor
                .as_ref()
                .is_some_and(|anchor| !allowed.contains(anchor))
            {
                self.anchor = None;
            }
            return;
        }
        if let Some(promoted) = order
            .iter()
            .find(|candidate| remaining.contains(*candidate))
            .cloned()
        {
            remaining.remove(&promoted);
            self.primary = Some(promoted);
            self.extras = remaining;
            if self
                .anchor
                .as_ref()
                .is_some_and(|anchor| !allowed.contains(anchor))
            {
                self.anchor = None;
            }
        } else {
            self.clear();
        }
    }

    pub(crate) fn drop_extras(&mut self) {
        self.extras.clear();
    }

    pub(crate) fn clear(&mut self) {
        self.primary = None;
        self.extras.clear();
        self.anchor = None;
    }
}

#[cfg(test)]
mod tests {
    use super::Selection;

    fn order(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    fn ids(selection: &Selection, order: &[String]) -> Vec<String> {
        selection.ids_in_order(order)
    }

    #[test]
    fn plain_click_replaces_selection_sets_anchor_and_rejects_ineligible_ids() {
        let order = order(&["a", "b", "c"]);
        let mut selection = Selection::new();

        selection.select_only("a", &order);
        assert_eq!(selection.primary(), Some("a"));
        assert!(selection.extras().is_empty());
        assert_eq!(selection.anchor(), Some("a"));
        assert!(selection.contains("a"));
        assert_eq!(selection.len(), 1);
        assert_eq!(ids(&selection, &order), vec!["a"]);

        // Plain click replaces a multi-selection and moves the anchor.
        selection.toggle("b", &order);
        selection.toggle("c", &order);
        assert_eq!(selection.primary(), Some("c"));
        assert_eq!(selection.len(), 3);
        selection.select_only("b", &order);
        assert_eq!(selection.primary(), Some("b"));
        assert!(selection.extras().is_empty(), "plain click clears extras");
        assert_eq!(selection.anchor(), Some("b"));
        assert_eq!(ids(&selection, &order), vec!["b"]);

        // A ghost/unknown/hidden id is not in the visible order: never selected.
        selection.select_only("ghost", &order);
        assert_eq!(
            selection.primary(),
            Some("b"),
            "ineligible plain click is a no-op"
        );
        assert!(selection.extras().is_empty());
        assert!(!selection.contains("ghost"));
    }

    #[test]
    fn toggle_adds_promotes_and_removes_with_store_order_promotion() {
        let order = order(&["a", "b", "c", "d"]);
        let mut selection = Selection::new();
        selection.select_only("b", &order);

        // Adding makes the new node primary and keeps the old primary selected.
        selection.toggle("d", &order);
        assert_eq!(selection.primary(), Some("d"));
        assert_eq!(
            selection
                .extras()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["b"]
        );
        assert_eq!(ids(&selection, &order), vec!["b", "d"]);

        selection.toggle("a", &order);
        assert_eq!(selection.primary(), Some("a"));
        assert_eq!(ids(&selection, &order), vec!["a", "b", "d"]);

        // Removing a non-primary extra leaves the primary untouched.
        selection.toggle("b", &order);
        assert_eq!(selection.primary(), Some("a"));
        assert_eq!(ids(&selection, &order), vec!["a", "d"]);

        // Removing the primary promotes the earliest remaining selected id in order.
        selection.toggle("a", &order);
        assert_eq!(selection.primary(), Some("d"));
        assert!(selection.extras().is_empty());
        assert_eq!(ids(&selection, &order), vec!["d"]);

        // Removing the last selected node clears everything.
        selection.toggle("d", &order);
        assert!(selection.is_empty());
        assert_eq!(selection.primary(), None);
        assert!(selection.extras().is_empty());
        assert_eq!(selection.anchor(), None);
        assert!(ids(&selection, &order).is_empty());

        // Toggling an unknown/ghost/ineligible id is a no-op.
        selection.toggle("ghost", &order);
        assert!(selection.is_empty());
        selection.select_only("c", &order);
        selection.toggle("ghost", &order);
        assert_eq!(selection.primary(), Some("c"));
        assert!(selection.extras().is_empty());
        assert_eq!(ids(&selection, &order), vec!["c"]);
    }

    #[test]
    fn toggle_promotes_earliest_remaining_extra_not_insertion_order() {
        let order = order(&["a", "b", "c", "d", "e"]);
        let mut selection = Selection::new();
        selection.select_only("d", &order);
        selection.toggle("c", &order); // primary c, extras d
        selection.toggle("a", &order); // primary a, extras c,d
        selection.toggle("e", &order); // primary e, extras a,c,d

        // Removing primary e leaves a, c, d; store order picks a even if insertion order differs.
        selection.toggle("e", &order);
        assert_eq!(selection.primary(), Some("a"));
        assert_eq!(ids(&selection, &order), vec!["a", "c", "d"]);
    }

    #[test]
    fn extend_uses_anchor_range_unions_current_selection_and_rejects_ineligible_ids() {
        let order = order(&["a", "b", "c", "d", "e"]);
        let mut selection = Selection::new();
        selection.select_only("b", &order);

        selection.extend("d", &order);
        assert_eq!(selection.primary(), Some("d"));
        assert!(selection.contains("a") == false);
        assert_eq!(ids(&selection, &order), vec!["b", "c", "d"]);
        assert_eq!(
            selection.anchor(),
            Some("b"),
            "shift-click keeps the plain-click anchor"
        );

        // Reversed range b..a unions with the current selection: nothing is lost.
        selection.extend("a", &order);
        assert_eq!(selection.primary(), Some("a"));
        assert_eq!(ids(&selection, &order), vec!["a", "b", "c", "d"]);
        assert_eq!(selection.anchor(), Some("b"));

        // Ineligible click is a no-op.
        selection.extend("ghost", &order);
        assert_eq!(selection.primary(), Some("a"));
        assert_eq!(ids(&selection, &order), vec!["a", "b", "c", "d"]);

        // With no anchor, extension selects just the clicked node.
        let mut fresh = Selection::new();
        fresh.extend("c", &order);
        assert_eq!(fresh.primary(), Some("c"));
        assert!(fresh.extras().is_empty());
        assert_eq!(ids(&fresh, &order), vec!["c"]);
    }

    #[test]
    fn extend_over_visible_order_skips_ids_omitted_from_it() {
        // A hidden connector would be omitted from the visible order; a range
        // over the remaining nodes never names it.
        let visible = order(&["a", "b", "d"]);
        let mut selection = Selection::new();
        selection.select_only("a", &visible);
        selection.extend("d", &visible);
        assert_eq!(ids(&selection, &visible), vec!["a", "b", "d"]);
        assert!(!selection.contains("c"));
        selection.toggle("c", &visible);
        assert!(
            !selection.contains("c"),
            "an id outside the visible order is ignored"
        );
    }

    #[test]
    fn retain_drops_missing_or_hidden_ids_and_promotes_in_store_order_or_clears() {
        let full = order(&["a", "b", "c", "d"]);
        let mut selection = Selection::new();
        selection.select_only("a", &full);
        selection.toggle("b", &full);
        selection.toggle("c", &full); // primary c, extras a,b

        // Primary survives while an extra disappears.
        selection.retain(&order(&["b", "c", "d"]));
        assert_eq!(selection.primary(), Some("c"));
        assert_eq!(ids(&selection, &full), vec!["b", "c"]);

        // Primary disappears: promote earliest remaining selected in store order.
        selection.retain(&order(&["b", "d"]));
        assert_eq!(selection.primary(), Some("b"));
        assert!(selection.extras().is_empty());
        assert_eq!(ids(&selection, &full), vec!["b"]);

        // Primary disappears with several extras left: earliest in order wins.
        let mut many = Selection::new();
        many.select_only("d", &full);
        many.toggle("c", &full);
        many.toggle("a", &full); // primary a, extras c,d, anchor d
        many.retain(&order(&["c", "d"])); // a vanished, promote c (earlier than d)
        assert_eq!(many.primary(), Some("c"));
        assert_eq!(ids(&many, &full), vec!["c", "d"]);

        // Nothing left clears primary, extras and anchor.
        many.retain(&[]);
        assert!(many.is_empty());
        assert_eq!(many.primary(), None);
        assert!(many.extras().is_empty());
        assert_eq!(many.anchor(), None);
    }

    #[test]
    fn drop_extras_keeps_only_primary_and_clear_drops_everything() {
        let full = order(&["a", "b", "c"]);
        let mut selection = Selection::new();
        selection.select_only("a", &full);
        selection.toggle("b", &full);
        selection.toggle("c", &full); // primary c, extras a,b

        selection.drop_extras();
        assert_eq!(selection.primary(), Some("c"));
        assert!(selection.extras().is_empty());
        assert_eq!(ids(&selection, &full), vec!["c"]);

        selection.clear();
        assert!(selection.is_empty());
        assert_eq!(selection.primary(), None);
        assert!(selection.extras().is_empty());
        assert_eq!(selection.anchor(), None);
        assert!(ids(&selection, &full).is_empty());
    }

    #[test]
    fn ids_in_order_is_stable_store_order_and_appends_unknown_selected_ids() {
        let mut selection = Selection::new();
        selection.primary = Some("c".into());
        selection.extras.insert("a".into());
        selection.extras.insert("d".into());
        selection.extras.insert("x".into());
        let result = selection.ids_in_order(&order(&["b", "a", "c", "d"]));
        assert_eq!(result, vec!["a", "c", "d", "x"]);
    }
}
