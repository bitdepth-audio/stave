//! Group tracks as a tree over the flat track list. A track names its
//! parent group by id ([`TrackData::group`](super::TrackData::group)); a
//! group comes before all of its descendants and they follow it with no
//! other track between them, so a subtree is always one contiguous run of
//! the list, and a parent always precedes its children (no cycles).
//! [`check`] holds a list to that; [`group`] and [`ungroup`] keep it.

use std::collections::HashSet;
use std::ops::Range;

use super::Track;

/// Where a track sits in the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node {
    /// Groups above it (0: top level).
    pub depth: usize,
    /// Its parent group's index in the list.
    pub parent: Option<usize>,
    /// Hidden under a folded group.
    pub hidden: bool,
    /// Its colour: its own, else its nearest coloured group's.
    pub color: Option<u8>,
}

/// Every track's [`Node`], in one pass. A track naming a group that is
/// not open where it stands (a damaged list) is taken as top level.
pub fn nodes(tracks: &[Track]) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::with_capacity(tracks.len());
    let mut open: Vec<usize> = Vec::new();
    for (i, t) in tracks.iter().enumerate() {
        match t.group {
            None => open.clear(),
            Some(g) => {
                while open.last().is_some_and(|&o| tracks[o].id != g) {
                    open.pop();
                }
            }
        }
        let node = match open.last() {
            Some(&p) => Node {
                depth: out[p].depth + 1,
                parent: Some(p),
                hidden: out[p].hidden || tracks[p].folded,
                color: t.color.or(out[p].color),
            },
            None => Node {
                depth: 0,
                parent: None,
                hidden: false,
                color: t.color,
            },
        };
        out.push(node);
        if t.is_group() {
            open.push(i);
        }
    }
    out
}

/// Whether the list is a valid tree: every `group` names a group track
/// before it whose run it continues, and no return track is grouped.
pub fn check(tracks: &[Track]) -> Result<(), String> {
    let mut open: Vec<u32> = Vec::new();
    for t in tracks {
        match t.group {
            None => open.clear(),
            Some(g) => {
                while open.last().is_some_and(|&o| o != g) {
                    open.pop();
                }
                if open.is_empty() {
                    return Err(match tracks.iter().find(|p| p.id == g) {
                        None => format!("“{}” is in a group that does not exist", t.name),
                        Some(p) if !p.is_group() => {
                            format!("“{}” is in “{}”, which is not a group", t.name, p.name)
                        }
                        Some(p) => format!(
                            "“{}” is not with the rest of its group “{}”",
                            t.name, p.name
                        ),
                    });
                }
                if t.is_return() {
                    return Err(format!("the return “{}” is in a group", t.name));
                }
            }
        }
        if t.is_group() {
            open.push(t.id);
        }
    }
    Ok(())
}

/// The index just past the subtree rooted at index `i`.
pub fn subtree_end(tracks: &[Track], i: usize) -> usize {
    let mut inside = vec![tracks[i].id];
    let mut j = i + 1;
    while let Some(t) = tracks.get(j) {
        if !t.group.is_some_and(|g| inside.contains(&g)) {
            break;
        }
        if t.is_group() {
            inside.push(t.id);
        }
        j += 1;
    }
    j
}

/// The run of track `id` and its descendants.
pub fn subtree(tracks: &[Track], id: u32) -> Option<Range<usize>> {
    let i = tracks.iter().position(|t| t.id == id)?;
    Some(i..subtree_end(tracks, i))
}

/// Track `id`'s groups, nearest first.
pub fn ancestors(tracks: &[Track], id: u32) -> Vec<u32> {
    let Some(i) = tracks.iter().position(|t| t.id == id) else {
        return Vec::new();
    };
    let nodes = nodes(tracks);
    let mut out = Vec::new();
    let mut at = nodes[i].parent;
    while let Some(p) = at {
        out.push(tracks[p].id);
        at = nodes[p].parent;
    }
    out
}

/// The ids of group `id`'s direct children, in order.
pub fn children(tracks: &[Track], id: u32) -> Vec<u32> {
    tracks
        .iter()
        .filter(|t| t.group == Some(id))
        .map(|t| t.id)
        .collect()
}

/// The indices of `ids` that have no ancestor among them, in list order:
/// what grouping or moving them moves (each with its subtree).
pub fn roots(tracks: &[Track], ids: &[u32]) -> Vec<usize> {
    let nodes = nodes(tracks);
    let chosen: HashSet<u32> = ids.iter().copied().collect();
    (0..tracks.len())
        .filter(|&i| chosen.contains(&tracks[i].id))
        .filter(|&i| {
            let mut at = nodes[i].parent;
            while let Some(p) = at {
                if chosen.contains(&tracks[p].id) {
                    return false;
                }
                at = nodes[p].parent;
            }
            true
        })
        .collect()
}

/// Put the tracks `ids` (each with its subtree) into the new group track
/// `group`, which takes the place of the first of them and joins that
/// one's parent. Each child that was not grouped before keeps its output
/// to restore when it leaves its last group, and now plays into the group.
pub fn group(tracks: &mut Vec<Track>, ids: &[u32], mut group: Track) -> Result<(), String> {
    let roots = roots(tracks, ids);
    let Some(&first) = roots.first() else {
        return Err("select the tracks to group".into());
    };
    if roots.iter().any(|&i| tracks[i].is_return()) {
        return Err("return tracks cannot be grouped".into());
    }
    let spans: Vec<Range<usize>> = roots.iter().map(|&i| i..subtree_end(tracks, i)).collect();
    group.group = tracks[first].group;
    // It takes the first one's colour (what it wore, own or inherited).
    group.color = group.color.or(nodes(tracks)[first].color);
    let gid = group.id;
    let mut rest = Vec::with_capacity(tracks.len() + 1);
    let mut moved = vec![group];
    for (i, mut t) in std::mem::take(tracks).into_iter().enumerate() {
        if !spans.iter().any(|s| s.contains(&i)) {
            rest.push(t);
            continue;
        }
        if roots.contains(&i) {
            t.group = Some(gid);
            if t.prior_output.is_none() {
                t.prior_output = Some(t.output.take());
            } else {
                t.output = None;
            }
        }
        moved.push(t);
    }
    // Nothing before the first root moves, so it is where the group goes.
    rest.splice(first..first, moved);
    *tracks = rest;
    check(tracks)
}

/// Dissolve group `id`: its children move up to its parent (a child left
/// in no group plays to its output from before it was grouped, unless it
/// was given another since) and the group track goes. Returns the children.
pub fn ungroup(tracks: &mut Vec<Track>, id: u32) -> Result<Vec<u32>, String> {
    let i = tracks
        .iter()
        .position(|t| t.id == id)
        .ok_or("no such track")?;
    if !tracks[i].is_group() {
        return Err(format!("“{}” is not a group", tracks[i].name));
    }
    let parent = tracks[i].group;
    let mut kids = Vec::new();
    for t in tracks.iter_mut().filter(|t| t.group == Some(id)) {
        kids.push(t.id);
        t.group = parent;
        if parent.is_none() {
            if let Some(prior) = t.prior_output.take() {
                if t.output.is_none() {
                    t.output = prior;
                }
            }
        }
    }
    tracks.remove(i);
    check(tracks)?;
    Ok(kids)
}

/// Copies of track `id` and everything in it, under new ids (tracks and
/// inserts from `next`, clips from `next_clip`), with their groups,
/// instrument inputs and plugin automation pointing at the copies; the
/// first is named "… copy". Returns where the originals are, and the copies.
pub fn copy_subtree(
    tracks: &[Track],
    id: u32,
    next: &mut u32,
    next_clip: &mut u32,
) -> Option<(Range<usize>, Vec<Track>)> {
    use crate::automation::Param;
    let span = subtree(tracks, id)?;
    let mut ids = std::collections::HashMap::new();
    for t in &tracks[span.clone()] {
        ids.insert(t.id, *next);
        *next += 1;
    }
    let mut copies = Vec::with_capacity(span.len());
    let mut all_uids = std::collections::HashMap::new();
    for (n, t) in tracks[span.clone()].iter().enumerate() {
        let mut t = t.clone();
        t.id = ids[&t.id];
        if n == 0 {
            t.name = format!("{} copy", t.name);
        } else {
            t.group = t.group.map(|g| ids.get(&g).copied().unwrap_or(g));
        }
        t.arm = false;
        t.solo = false;
        let mut uids = std::collections::HashMap::new();
        for ins in &mut t.inserts {
            uids.insert(ins.uid, *next);
            ins.uid = *next;
            *next += 1;
        }
        let remap = |p: &mut Param| {
            if let Param::Plugin { insert, .. } = p {
                if let Some(u) = uids.get(insert) {
                    *insert = *u;
                }
            }
        };
        for e in &mut t.automation {
            remap(&mut e.param);
        }
        for p in &mut t.lanes {
            remap(p);
        }
        all_uids.extend(uids);
        let mut clips: Vec<super::Clip> = t.clips.iter().cloned().collect();
        for c in &mut clips {
            *next_clip += 1;
            c.id = *next_clip;
        }
        t.clips = clips.into();
        copies.push(t);
    }
    // An instrument input inside the copy now comes from the copied instrument.
    for c in &mut copies {
        if let Some(p) = c.plugin_input.as_mut() {
            if let (Some(&track), Some(&insert)) = (ids.get(&p.track), all_uids.get(&p.insert)) {
                (p.track, p.insert) = (track, insert);
            }
        }
    }
    Some((span, copies))
}

/// Whether each track's own audio is heard, as mute and solo leave it
/// (Ableton's semantics): muting a group silences everything in it, and
/// with any track soloed only the soloed ones and everything in a
/// soloed group are.
pub fn audible(tracks: &[Track]) -> Vec<bool> {
    let nodes = nodes(tracks);
    let soloing = tracks.iter().any(|t| t.solo);
    let mut muted = vec![false; tracks.len()];
    let mut soloed = vec![false; tracks.len()];
    for (i, t) in tracks.iter().enumerate() {
        let (m, s) = nodes[i]
            .parent
            .map_or((false, false), |p| (muted[p], soloed[p]));
        muted[i] = m || t.mute;
        soloed[i] = s || t.solo;
    }
    (0..tracks.len())
        .map(|i| !muted[i] && (!soloing || soloed[i]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Kind, Session};

    fn t(id: u32, kind: Kind, group: Option<u32>) -> Track {
        let mut t = Track::new(id, kind, format!("t{id}"));
        t.group = group;
        t
    }

    fn ids(tracks: &[Track]) -> Vec<(u32, Option<u32>)> {
        tracks.iter().map(|t| (t.id, t.group)).collect()
    }

    #[test]
    fn check_holds_the_list_to_a_contiguous_tree() {
        let ok = [
            t(1, Kind::Group, None),
            t(2, Kind::Audio, Some(1)),
            t(3, Kind::Group, Some(1)),
            t(4, Kind::Midi, Some(3)),
            t(5, Kind::Audio, Some(1)),
            t(6, Kind::Audio, None),
        ];
        assert_eq!(check(&ok), Ok(()));
        assert_eq!(subtree_end(&ok, 0), 5);
        assert_eq!(subtree_end(&ok, 2), 4);
        assert_eq!(subtree(&ok, 6), Some(5..6));
        assert_eq!(ancestors(&ok, 4), [3, 1]);
        assert_eq!(children(&ok, 1), [2, 3, 5]);
        assert_eq!(
            nodes(&ok).iter().map(|n| n.depth).collect::<Vec<_>>(),
            [0, 1, 1, 2, 1, 0]
        );
        // A child separated from its group.
        let split = [
            t(1, Kind::Group, None),
            t(2, Kind::Audio, None),
            t(3, Kind::Audio, Some(1)),
        ];
        assert!(check(&split).unwrap_err().contains("not with the rest"));
        // A child before its group (a cycle needs one).
        let early = [t(2, Kind::Audio, Some(1)), t(1, Kind::Group, Some(2))];
        assert!(check(&early).is_err());
        let not_group = [t(1, Kind::Audio, None), t(2, Kind::Audio, Some(1))];
        assert!(check(&not_group).unwrap_err().contains("not a group"));
        let missing = [t(2, Kind::Audio, Some(9))];
        assert!(check(&missing).unwrap_err().contains("does not exist"));
        let ret = [t(1, Kind::Group, None), t(2, Kind::Return, Some(1))];
        assert!(check(&ret).unwrap_err().contains("return"));
    }

    #[test]
    fn grouping_moves_whole_subtrees_under_a_new_group_at_the_first() {
        let mut tracks = vec![
            t(1, Kind::Audio, None),
            t(2, Kind::Group, None),
            t(3, Kind::Audio, Some(2)),
            t(4, Kind::Audio, None),
            t(5, Kind::Audio, None),
            t(6, Kind::Return, None),
        ];
        tracks[3].output = Some("Phones".into());
        // 3 is inside 2, which is selected too: it moves with 2.
        group(
            &mut tracks,
            &[4, 2, 3],
            Track::new(7, Kind::Group, "Group".into()),
        )
        .unwrap();
        assert_eq!(
            ids(&tracks),
            [
                (1, None),
                (7, None),
                (2, Some(7)),
                (3, Some(2)),
                (4, Some(7)),
                (5, None),
                (6, None)
            ]
        );
        assert_eq!(tracks[4].output, None, "it plays into the group");
        assert_eq!(tracks[4].prior_output, Some(Some("Phones".into())));
        assert_eq!(tracks[2].prior_output, Some(None));
        assert_eq!(
            tracks[3].prior_output, None,
            "a grandchild keeps its routing"
        );
        // Nested: group 4 alone inside 7.
        group(
            &mut tracks,
            &[4],
            Track::new(8, Kind::Group, "Group".into()),
        )
        .unwrap();
        assert_eq!(&ids(&tracks)[4..6], [(8, Some(7)), (4, Some(8))]);
        assert_eq!(
            tracks[5].prior_output,
            Some(Some("Phones".into())),
            "kept from before"
        );
        // Ungrouping 8 puts 4 back into 7 (still into the group).
        assert_eq!(ungroup(&mut tracks, 8).unwrap(), [4]);
        assert_eq!(tracks[4].group, Some(7));
        assert_eq!(tracks[4].output, None);
        // Ungrouping 7 brings back each child's own output.
        assert_eq!(ungroup(&mut tracks, 7).unwrap(), [2, 4]);
        assert_eq!(
            ids(&tracks),
            [
                (1, None),
                (2, None),
                (3, Some(2)),
                (4, None),
                (5, None),
                (6, None)
            ]
        );
        assert_eq!(tracks[3].output, Some("Phones".into()));
        assert_eq!(tracks[3].prior_output, None);
        assert!(ungroup(&mut tracks, 4).unwrap_err().contains("not a group"));
    }

    #[test]
    fn grouping_refuses_returns_and_nothing() {
        let mut tracks = vec![t(1, Kind::Audio, None), t(2, Kind::Return, None)];
        let g = || Track::new(3, Kind::Group, "Group".into());
        assert!(group(&mut tracks, &[1, 2], g())
            .unwrap_err()
            .contains("return"));
        assert!(group(&mut tracks, &[], g()).is_err());
        assert_eq!(ids(&tracks), [(1, None), (2, None)], "unchanged");
    }

    #[test]
    fn tracks_from_different_groups_join_the_first_ones_parent() {
        let mut tracks = vec![
            t(1, Kind::Group, None),
            t(2, Kind::Audio, Some(1)),
            t(3, Kind::Audio, Some(1)),
            t(4, Kind::Audio, None),
        ];
        group(
            &mut tracks,
            &[3, 4],
            Track::new(5, Kind::Group, "Group".into()),
        )
        .unwrap();
        assert_eq!(
            ids(&tracks),
            [
                (1, None),
                (2, Some(1)),
                (5, Some(1)),
                (3, Some(5)),
                (4, Some(5))
            ]
        );
    }

    #[test]
    fn mute_and_solo_follow_the_groups() {
        let mut tracks = vec![
            t(1, Kind::Group, None),
            t(2, Kind::Audio, Some(1)),
            t(3, Kind::Audio, Some(1)),
            t(4, Kind::Audio, None),
        ];
        assert_eq!(audible(&tracks), [true; 4]);
        tracks[0].solo = true;
        assert_eq!(audible(&tracks), [true, true, true, false]);
        tracks[0].solo = false;
        tracks[0].mute = true;
        assert_eq!(audible(&tracks), [false, false, false, true]);
        tracks[0].mute = false;
        tracks[2].solo = true;
        assert_eq!(audible(&tracks), [false, false, true, false]);
    }

    #[test]
    fn a_session_with_groups_round_trips_and_a_damaged_one_is_refused() {
        let mut f = Session {
            next: 4,
            ..Default::default()
        };
        let mut g = t(1, Kind::Group, None);
        g.folded = true;
        let mut child = t(2, Kind::Audio, Some(1));
        child.prior_output = Some(None);
        let mut other = t(3, Kind::Audio, Some(1));
        other.prior_output = Some(Some("Phones".into()));
        f.tracks = vec![g, child, other].into();
        let json = serde_json::to_string(&f).unwrap();
        assert!(json.contains(r#""kind":"group""#), "{json}");
        assert!(json.contains(r#""folded":true"#));
        assert!(
            json.contains(r#""prior_output":null"#),
            "an empty output survives: {json}"
        );
        let back = Session::parse(json.as_bytes()).unwrap();
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
        assert_eq!(back.tracks[1].prior_output, Some(None));
        assert_eq!(back.tracks[2].prior_output, Some(Some("Phones".into())));
        let damaged = json.replace(r#""group":1"#, r#""group":3"#);
        let e = Session::parse(damaged.as_bytes()).err().unwrap();
        assert!(e.contains("damaged"), "{e}");
    }

    #[test]
    fn a_format_3_project_migrates_and_newer_or_corrupt_formats_are_refused() {
        let v3 = br#"{"format":3,"next":3,"tracks":[
            {"id":1,"kind":"audio","name":"Gtr","output":"Phones"},
            {"id":2,"kind":"return","name":"A"}]}"#;
        let f = Session::parse(v3).unwrap();
        assert_eq!(f.format, 4);
        assert_eq!(f.tracks[0].group, None);
        assert!(!f.tracks[0].folded);
        assert_eq!(f.tracks[0].prior_output, None);
        assert_eq!(f.tracks[0].output.as_deref(), Some("Phones"));
        let out = serde_json::to_string(&f).unwrap();
        assert!(!out.contains("group") && !out.contains("folded") && !out.contains("prior"));
        // A newer file is refused for its format, even where its tracks
        // would not parse here (a kind this Bloom does not know).
        let v5 = br#"{"format":5,"next":2,"tracks":[{"id":1,"kind":"hologram","name":"x"}]}"#;
        let e = Session::parse(v5).err().unwrap();
        assert_eq!(
            e,
            "the project was saved by a newer Bloom (format 5; this one reads up to 4)"
        );
        for bad in [
            &br#"{"format":0,"next":1,"tracks":[]}"#[..],
            br#"{"format":"x","next":1,"tracks":[]}"#,
        ] {
            let e = Session::parse(bad).err().unwrap();
            assert!(e.contains("damaged"), "{e}");
        }
    }
}
