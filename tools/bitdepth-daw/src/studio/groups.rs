//! Group tracks (⌘G / ⌘⇧G) and the multi-track selection they act on.
//! The tree itself (what may be grouped, where things move) is
//! `session::groups`; here it becomes one undo step, a rebuilt graph and
//! a selection.

use super::{lock, Shared, Studio};
use crate::session::{groups, Kind, Track};

impl Studio {
    /// The selected tracks in track order: the multi-selection if the
    /// focused track (`selected`) is part of it, else the focused track.
    pub(super) fn selection(&self) -> Vec<u32> {
        let Some(focus) = self.selected else {
            return Vec::new();
        };
        if !self.selected_tracks.contains(&focus) {
            return vec![focus];
        }
        self.session
            .tracks
            .iter()
            .map(|t| t.id)
            .filter(|id| self.selected_tracks.contains(id))
            .collect()
    }

    /// Select exactly `ids` (in track order), focusing `focus`.
    fn select_set(&mut self, mut ids: Vec<u32>, focus: u32) {
        ids.retain(|id| self.session.tracks.iter().any(|t| t.id == *id));
        if ids.is_empty() {
            return;
        }
        let focus = if ids.contains(&focus) { focus } else { ids[0] };
        let was = (self.selected, self.selection());
        self.selected = Some(focus);
        self.selected_tracks = ids;
        if was != (self.selected, self.selection()) {
            self.notify();
        }
    }

    /// Remove track `id` from everything that names it: other tracks'
    /// instrument inputs, sends and send automation, and the selection.
    pub(super) fn forget_track(&mut self, id: u32) {
        let send = crate::automation::Param::Send(id);
        for t in &mut self.session.tracks {
            if t.plugin_input.is_some_and(|p| p.track == id)
                || t.parked_plugin_input.is_some_and(|p| p.input.track == id)
            {
                t.disconnect_plugin_input();
            }
            if t.sends.contains_key(&id) {
                t.sends.remove(&id);
            }
            if t.envelope(send).is_some() {
                t.automation.retain(|e| e.param != send);
            }
            if t.lanes.contains(&send) {
                t.lanes.retain(|p| *p != send);
            }
        }
        self.selected_tracks.retain(|t| *t != id);
    }

    /// Put `ids` (or, if empty, the selection) into a new group, one undo
    /// step. Returns the group's id.
    fn group(&mut self, ids: &[u32]) -> Result<u32, String> {
        if self.activity.blocks_edit() {
            return Err("finish recording or rendering before grouping tracks".into());
        }
        let ids = if ids.is_empty() {
            self.selection()
        } else {
            ids.to_vec()
        };
        for id in &ids {
            self.track_index(*id)?;
        }
        let id = self.session.next;
        let group = Track::new(id, Kind::Group, "Group".into());
        let mut planned = self.session.tracks.clone().into_vec();
        groups::group(&mut planned, &ids, group)?;
        self.checkpoint("Group tracks", None);
        self.session.next += 1;
        self.session.tracks = planned.into();
        self.select_set(vec![id], id);
        self.save();
        self.rebuild();
        self.push_faders();
        Ok(id)
    }

    /// Dissolve the groups among `ids` (or the selection), one undo step;
    /// their children are selected. Returns the children.
    fn ungroup(&mut self, ids: &[u32]) -> Result<Vec<u32>, String> {
        if self.activity.blocks_edit() {
            return Err("finish recording or rendering before ungrouping tracks".into());
        }
        let ids = if ids.is_empty() {
            self.selection()
        } else {
            ids.to_vec()
        };
        let chosen: Vec<u32> = self
            .session
            .tracks
            .iter()
            .filter(|t| t.is_group() && ids.contains(&t.id))
            .map(|t| t.id)
            .collect();
        if chosen.is_empty() {
            return Err("select a group track to ungroup".into());
        }
        let mut planned = self.session.tracks.clone().into_vec();
        let mut kids = Vec::new();
        for g in &chosen {
            kids.extend(groups::ungroup(&mut planned, *g)?);
        }
        // A group that was inside another chosen one is gone: its children
        // moved up again.
        kids.retain(|k| !chosen.contains(k));
        self.checkpoint("Ungroup tracks", None);
        self.session.tracks = planned.into();
        for g in &chosen {
            self.forget_track(*g);
        }
        if let Some(&first) = kids.first() {
            self.select_set(kids.clone(), first);
        } else {
            let first = self.session.tracks.first().map(|t| t.id);
            self.selected = first;
            self.selected_tracks.clear();
        }
        self.save();
        self.rebuild();
        self.push_faders();
        Ok(kids)
    }
}

/// Group `ids` (the selection if empty) into a new group track named
/// "Group" at the first of them: one undo step. Returns its id.
pub fn group_tracks(st: &Shared, ids: &[u32]) -> Result<u32, String> {
    lock(st).group(ids)
}

/// Ungroup the group tracks among `ids` (the selection if empty), each
/// child going back to its routing from before: one undo step. Returns
/// the children, now selected.
pub fn ungroup_tracks(st: &Shared, ids: &[u32]) -> Result<Vec<u32>, String> {
    lock(st).ungroup(ids)
}

/// Fold or unfold group `id` (a view setting: saved, not an undo step).
pub fn set_folded(st: &Shared, id: u32, folded: bool) -> Result<(), String> {
    let mut s = lock(st);
    let i = s.track_index(id)?;
    if !s.session.tracks[i].is_group() {
        return Err("only a group track folds".into());
    }
    if s.session.tracks[i].folded != folded {
        s.session.tracks[i].folded = folded;
        s.save();
    }
    Ok(())
}

/// ⌘-click: add track `id` to the selection, or take it out.
pub fn select_toggle(st: &Shared, id: u32) {
    let mut s = lock(st);
    let mut ids = s.selection();
    if let Some(at) = ids.iter().position(|t| *t == id) {
        if ids.len() == 1 {
            return;
        }
        ids.remove(at);
        let focus = if s.selected == Some(id) {
            ids[0]
        } else {
            s.selected.unwrap_or(ids[0])
        };
        s.select_set(ids, focus);
    } else {
        ids.push(id);
        s.select_set(ids, id);
    }
}

/// ⇧-click: select every track from the focused one to `id` (in the list's
/// order, so a folded group's hidden children come along).
pub fn select_range(st: &Shared, id: u32) {
    let mut s = lock(st);
    let tracks = &s.session.tracks;
    let Some(to) = tracks.iter().position(|t| t.id == id) else {
        return;
    };
    let from = s
        .selected
        .and_then(|f| tracks.iter().position(|t| t.id == f))
        .unwrap_or(to);
    let (a, b) = (from.min(to), from.max(to));
    let ids = tracks[a..=b].iter().map(|t| t.id).collect();
    let focus = s.selected.unwrap_or(id);
    s.select_set(ids, focus);
}

/// Select exactly `ids` (the API's `track=1,2`), focusing the first.
pub fn select_tracks(st: &Shared, ids: &[u32]) -> Result<(), String> {
    let mut s = lock(st);
    for id in ids {
        s.track_index(*id)?;
    }
    let Some(&first) = ids.first() else {
        return Err("name at least one track".into());
    };
    s.select_set(ids.to_vec(), first);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::{delete, duplicate_track, new_track, redo, snapshot, test_shared, undo};

    fn tr(id: u32, kind: Kind) -> Track {
        Track::new(id, kind, format!("t{id}"))
    }

    fn layout(st: &Shared) -> Vec<(u32, Option<u32>)> {
        snapshot(st)
            .tracks
            .iter()
            .map(|t| (t.id, t.group))
            .collect()
    }

    fn studio() -> Shared {
        let st = test_shared(vec![
            tr(1, Kind::Audio),
            tr(2, Kind::Midi),
            tr(3, Kind::Audio),
            tr(4, Kind::Return),
        ]);
        lock(&st).session.next = 5;
        st
    }

    #[test]
    fn click_shift_click_and_command_click_select() {
        let st = studio();
        crate::studio::select(&st, 1);
        select_range(&st, 3);
        assert_eq!(snapshot(&st).selected_tracks, [1, 2, 3]);
        assert_eq!(snapshot(&st).selected, Some(1), "the anchor stays");
        select_toggle(&st, 2);
        assert_eq!(snapshot(&st).selected_tracks, [1, 3]);
        select_toggle(&st, 4);
        assert_eq!(snapshot(&st).selected_tracks, [1, 3, 4]);
        assert_eq!(snapshot(&st).selected, Some(4));
        crate::studio::select(&st, 2);
        assert_eq!(snapshot(&st).selected_tracks, [2], "a click selects one");
        select_tracks(&st, &[3, 1]).unwrap();
        assert_eq!(snapshot(&st).selected_tracks, [1, 3]);
        assert!(select_tracks(&st, &[9]).is_err());
    }

    #[test]
    fn group_and_ungroup_are_one_undo_step_each() {
        let st = studio();
        crate::studio::test_trace(&st);
        select_tracks(&st, &[2, 3]).unwrap();
        let g = group_tracks(&st, &[]).unwrap();
        assert_eq!(g, 5);
        assert_eq!(
            crate::studio::test_trace(&st),
            "Group tracks|1|graph,faders",
            "one step, one save, one rebuild"
        );
        assert_eq!(
            layout(&st),
            [(1, None), (5, None), (2, Some(5)), (3, Some(5)), (4, None)]
        );
        let snap = snapshot(&st);
        assert_eq!(
            (snap.tracks[1].name.as_str(), snap.tracks[1].kind),
            ("Group", Kind::Group)
        );
        assert_eq!(snap.selected_tracks, [5]);
        assert_eq!(snap.can_undo, Some("Group tracks"));
        // Nested.
        let inner = group_tracks(&st, &[3]).unwrap();
        assert_eq!(&layout(&st)[3..5], [(inner, Some(5)), (3, Some(inner))]);
        assert_eq!(undo(&st), Some("Group tracks"));
        assert_eq!(undo(&st), Some("Group tracks"));
        assert_eq!(layout(&st), [(1, None), (2, None), (3, None), (4, None)]);
        assert_eq!(redo(&st), Some("Group tracks"));
        assert_eq!(layout(&st)[1], (5, None));
        crate::studio::test_trace(&st);
        assert_eq!(ungroup_tracks(&st, &[5]).unwrap(), [2, 3]);
        assert_eq!(
            crate::studio::test_trace(&st),
            "Ungroup tracks|1|graph,faders"
        );
        assert_eq!(layout(&st), [(1, None), (2, None), (3, None), (4, None)]);
        assert_eq!(
            snapshot(&st).selected_tracks,
            [2, 3],
            "the children are selected"
        );
        assert_eq!(undo(&st), Some("Ungroup tracks"));
        assert_eq!(layout(&st)[2], (2, Some(5)));
    }

    #[test]
    fn grouping_refuses_returns_and_ungrouping_needs_a_group() {
        let st = studio();
        let e = group_tracks(&st, &[3, 4]).unwrap_err();
        assert!(e.contains("return"), "{e}");
        assert!(ungroup_tracks(&st, &[1]).unwrap_err().contains("group"));
        assert!(group_tracks(&st, &[9]).is_err());
        assert_eq!(snapshot(&st).can_undo, None, "nothing changed");
    }

    #[test]
    fn delete_duplicate_and_add_respect_the_subtree() {
        let st = studio();
        let g = group_tracks(&st, &[2, 3]).unwrap();
        // A new track below a child joins its group.
        crate::studio::select(&st, 2);
        let n = new_track(&st, Kind::Audio);
        assert_eq!(
            &layout(&st)[2..5],
            [(2, Some(g)), (n, Some(g)), (3, Some(g))]
        );
        // Below the group itself, it goes after the whole group.
        crate::studio::select(&st, g);
        let after = new_track(&st, Kind::Audio);
        assert_eq!(layout(&st)[5], (after, None));
        // Duplicating the group copies its children under the copy.
        let copy = duplicate_track(&st, g).unwrap();
        let l = layout(&st);
        let at = l.iter().position(|x| x.0 == copy).unwrap();
        assert_eq!(at, 5, "right after the original's subtree");
        assert_eq!(l[at].1, None);
        assert!(l[at + 1..at + 4].iter().all(|x| x.1 == Some(copy)), "{l:?}");
        crate::session::groups::check(&snapshot(&st).tracks).unwrap();
        // Deleting a group deletes what is in it.
        delete(&st, g);
        let l = layout(&st);
        assert!(l.iter().all(|x| ![g, 2, 3, n].contains(&x.0)), "{l:?}");
        crate::session::groups::check(&snapshot(&st).tracks).unwrap();
        assert_eq!(undo(&st), Some("Delete track"));
        assert_eq!(layout(&st)[1], (g, None));
    }

    #[test]
    fn folding_is_saved_but_not_a_step() {
        let st = studio();
        let g = group_tracks(&st, &[1]).unwrap();
        set_folded(&st, g, true).unwrap();
        assert!(snapshot(&st).tracks[0].folded);
        assert_eq!(snapshot(&st).can_undo, Some("Group tracks"));
        assert!(set_folded(&st, 1, true).is_err());
    }
}
