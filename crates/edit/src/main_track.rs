//! Main track mode: V1 holds the story as one chain, and every other clip hangs on the part of the
//! chain under its start.
//!
//! With [`Sequence::main_track_mode`] on, an edit on V1 never leaves a gap behind or needs one to
//! work: a deleted clip takes its space with it, a moved clip makes room where it lands and closes
//! the space it left, a trim pushes or pulls everything after the clip, and a clip placed on V1 goes
//! in at the nearest cut (or, with `exact`, splits the clip under it). Gaps already on V1 stay: they
//! are stretches of the chain and move like clips. Captions, sequence markers (when asked) and the
//! clips on every other track follow the V1 clip, or gap, under their start and keep their distance
//! from its first frame, so a trimmed head pulls them along with the frames they sat on; a clip
//! linked to a V1 clip (its sound) follows that clip. A clip whose V1 clip goes away stays where
//! that clip was. Clips that follow never overwrite: one that would land on material goes to the
//! next free track of its kind, or to a new one. Clips past the end of V1 stay where they are, and
//! so does everything on a locked track.

use std::collections::HashMap;

use filmcraft_project::{ClipId, Sequence, Track, TrackId, TrackItem, TrackKind};
use filmcraft_time::Tick;

use super::{
    Edge, EditCtx, EditError, Result, TrimMode, clamp_trim, move_edge, place, razor_items, track_range_empty, transitions_follow_cuts, unlocked_track,
};

/// The main track: the first video track.
pub fn main_track(seq: &Sequence) -> Option<TrackId> {
    seq.video_tracks.first().map(|t| t.id)
}

/// Whether main track mode takes an edit of `clips`: the mode is on and one of them is on the main
/// track.
pub fn handles(seq: &Sequence, clips: &[ClipId]) -> bool {
    seq.main_track_mode && main_track(seq).is_some_and(|m| clips.iter().any(|c| seq.find_item(*c).is_some_and(|(t, _)| t == m)))
}

/// Whether main track mode takes an edit that puts clips on `tracks` or moves `clips`.
pub fn handles_landing(seq: &Sequence, clips: &[ClipId], tracks: &[TrackId]) -> bool {
    seq.main_track_mode && (handles(seq, clips) || main_track(seq).is_some_and(|m| tracks.contains(&m)))
}

/// A stretch of the chain. `orig` is the time it covered before the edit (`None`: it came in with
/// the edit), which is how the clips on other tracks find the stretch they hang on.
#[derive(Clone, Debug)]
enum Elem {
    Clip {
        item: Box<TrackItem>,
        orig: Option<(Tick, Tick)>,
    },
    /// Empty time. A zero `dur` marks where a clip that left the chain was.
    Gap {
        dur: Tick,
        orig: (Tick, Tick),
    },
}

impl Elem {
    fn dur(&self) -> Tick {
        match self {
            Elem::Clip { item, .. } => item.duration,
            Elem::Gap { dur, .. } => *dur,
        }
    }
    fn orig(&self) -> Option<(Tick, Tick)> {
        match self {
            Elem::Clip { orig, .. } => *orig,
            Elem::Gap { orig, .. } => Some(*orig),
        }
    }
    /// The time a follower's distance is measured from: a clip's start as the edit left it (a
    /// trimmed head moves it with the frames), a gap's start before the edit.
    fn reference(&self) -> Tick {
        match self {
            Elem::Clip { item, .. } => item.start,
            Elem::Gap { orig, .. } => orig.0,
        }
    }
    fn is_mark(&self) -> bool {
        matches!(self, Elem::Gap { dur, .. } if *dur == Tick::ZERO)
    }
}

struct Spine {
    track: TrackId,
    elems: Vec<Elem>,
    /// Where the chain ended before the edit.
    end: Tick,
}

impl Spine {
    fn new(seq: &Sequence) -> Result<Spine> {
        let track = main_track(seq).ok_or(EditError::Nothing)?;
        let tr = seq.track(track).ok_or(EditError::NoTrack(track))?;
        if tr.locked {
            return Err(EditError::Locked);
        }
        let mut items = tr.items.clone();
        items.sort_by_key(|i| i.start);
        let mut elems = Vec::with_capacity(items.len() * 2);
        let mut cursor = Tick::ZERO;
        for item in items {
            if item.start > cursor {
                elems.push(Elem::Gap { dur: item.start - cursor, orig: (cursor, item.start) });
            }
            cursor = cursor.max(item.end());
            elems.push(Elem::Clip { orig: Some((item.start, item.end())), item: Box::new(item) });
        }
        Ok(Spine { track, elems, end: cursor })
    }

    fn position(&self, clip: ClipId) -> Option<usize> {
        self.elems.iter().position(|e| matches!(e, Elem::Clip { item, .. } if item.id == clip))
    }

    /// Take a clip out of the chain. With `mark`, a zero-length gap stays where it was, for the
    /// clips that hung on it.
    fn take(&mut self, clip: ClipId, mark: bool) -> Option<Elem> {
        let i = self.position(clip)?;
        let elem = self.elems.remove(i);
        if mark && let Some(orig) = elem.orig() {
            self.elems.insert(i, Elem::Gap { dur: Tick::ZERO, orig });
        }
        Some(elem)
    }

    /// Where something dropped at `t` (time before the edit) goes into the chain: before or after
    /// the clip it lands on, whichever cut is nearer; inside a gap, right at `t` (the gap splits);
    /// past the end, at the end.
    fn slot(&mut self, t: Tick) -> usize {
        let mut after = 0;
        for i in 0..self.elems.len() {
            let Some((s, e)) = self.elems[i].orig() else { continue };
            if s <= t {
                after = i + 1;
            }
            if self.elems[i].is_mark() || t < s || t >= e {
                continue;
            }
            match self.elems[i] {
                Elem::Clip { .. } => return if t - s < e - t { i } else { i + 1 },
                Elem::Gap { dur, orig } => {
                    let cut = t - s;
                    if cut == Tick::ZERO {
                        return i;
                    }
                    let left = cut.min(dur);
                    self.elems[i] = Elem::Gap { dur: left, orig: (orig.0, t) };
                    self.elems.insert(i + 1, Elem::Gap { dur: dur - left, orig: (t, orig.1) });
                    return i + 1;
                }
            }
        }
        after
    }

    /// The stretch a clip hangs on: the chain clip it is linked to, else the stretch its start
    /// (before the edit) fell in. `None` past the end of the chain or for a clip that is new.
    fn anchor(&self, before_start: Option<Tick>, link: Option<u64>) -> Option<usize> {
        if let Some(l) = link
            && let Some(i) = self.elems.iter().position(|e| matches!(e, Elem::Clip { item, .. } if item.link == Some(l)))
        {
            return Some(i);
        }
        let t = before_start?;
        if t >= self.end {
            return None;
        }
        self.elems.iter().position(|e| e.orig().is_some_and(|(s, e)| s <= t && t < e))
    }

    /// Each stretch's start once the chain is closed up.
    fn layout(&self) -> Vec<Tick> {
        let mut cursor = Tick::ZERO;
        self.elems
            .iter()
            .map(|e| {
                let at = cursor;
                cursor += e.dur();
                at
            })
            .collect()
    }

    /// Where a follower that starts at `start` now lands, measured from stretch `i`.
    fn landing(&self, layout: &[Tick], i: usize, start: Tick) -> Tick {
        (layout[i] + (start - self.elems[i].reference())).max(Tick::ZERO)
    }
}

/// Delete `items`: the ones on the main track leave the chain and take their time with them; the
/// others are removed as a plain delete removes them. Linked partners go only when listed.
pub fn delete(seq: &mut Sequence, items: &[ClipId], markers: bool, ctx: &mut EditCtx) -> Result<()> {
    let before = seq.clone();
    let mut spine = Spine::new(seq)?;
    for c in items {
        spine.take(*c, true);
    }
    super::delete_items(seq, items);
    finish(seq, &before, spine, Vec::new(), markers, ctx)
}

/// Close the gap on the main track at `t`.
pub fn close_gap(seq: &mut Sequence, t: Tick, markers: bool, ctx: &mut EditCtx) -> Result<()> {
    let before = seq.clone();
    let mut spine = Spine::new(seq)?;
    let i =
        spine.elems.iter().position(|e| matches!(e, Elem::Gap { orig, dur } if *dur > Tick::ZERO && orig.0 <= t && t < orig.1)).ok_or(EditError::Nothing)?;
    if let Elem::Gap { dur, .. } = &mut spine.elems[i] {
        *dur = Tick::ZERO;
    }
    finish(seq, &before, spine, Vec::new(), markers, ctx)
}

/// Move clips: `moves` is (clip, destination track, new start). Clips landing on the main track go
/// in as one block, in the order of their new starts, at the cut nearest the first one; clips that
/// leave it close up behind them. A linked partner of a clip that lands on the main track follows
/// that clip, wherever its own move asked it to go. Clips moved to other tracks land where asked,
/// or on the next free track.
pub fn move_items(seq: &mut Sequence, moves: &[(ClipId, TrackId, Tick)], markers: bool, ctx: &mut EditCtx) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for (clip, _, _) in moves {
        if !seen.insert(*clip) {
            return Err(EditError::Other(format!("clip {} is listed more than once in this move", clip.0)));
        }
    }
    let before = seq.clone();
    let mut spine = Spine::new(seq)?;
    let main = spine.track;
    // the links of the clips that end up in the chain: their partners follow them
    let chained: Vec<u64> = moves.iter().filter(|m| m.1 == main).filter_map(|m| before.find_item(m.0).and_then(|(_, i)| i.link)).collect();
    let mut onto: Vec<(Tick, Elem)> = Vec::new();
    let mut explicit: Vec<(TrackId, TrackItem)> = Vec::new();
    for &(clip, dest, t) in moves {
        let (src, it) = before.find_item(clip).ok_or(EditError::NoItem(clip))?;
        if before.track(src).is_some_and(|tr| tr.locked) || before.track(dest).ok_or(EditError::NoTrack(dest))?.locked {
            return Err(EditError::Locked);
        }
        let t = t.max(Tick::ZERO);
        if src == main {
            let elem = spine.take(clip, dest != main).ok_or(EditError::NoItem(clip))?;
            match elem {
                Elem::Clip { item, .. } if dest != main => explicit.push((dest, TrackItem { start: t, ..*item })),
                elem => onto.push((t, elem)),
            }
            continue;
        }
        if dest != main && it.link.is_some_and(|l| chained.contains(&l)) {
            continue;
        }
        let item = it.clone();
        if let Some(tr) = seq.track_mut(src) {
            tr.items.retain(|i| i.id != clip);
        }
        if dest == main {
            onto.push((t, Elem::Clip { item: Box::new(item), orig: None }));
        } else {
            explicit.push((dest, TrackItem { start: t, ..item }));
        }
    }
    onto.sort_by_key(|o| o.0);
    if let Some(&(t, _)) = onto.first() {
        let at = spine.slot(t);
        spine.elems.splice(at..at, onto.into_iter().map(|o| o.1));
    }
    finish(seq, &before, spine, explicit, markers, ctx)
}

/// Trim one edge of a main-track clip and its linked partners (`clips`, the main-track clip
/// first) by up to `delta`; what follows on the chain moves with the edge. Returns the delta
/// applied, limited by every member's media.
pub fn trim(seq: &mut Sequence, clips: &[ClipId], edge: Edge, delta: Tick, markers: bool, ctx: &mut EditCtx) -> Result<Tick> {
    let mut d = delta;
    for c in clips {
        unlocked_track(seq, *c)?;
        let x = clamp_trim(seq, *c, edge, TrimMode::Ripple, d, ctx)?;
        if x.abs() < d.abs() {
            d = x;
        }
    }
    if d == Tick::ZERO {
        return Ok(d);
    }
    let before = seq.clone();
    let mut spine = Spine::new(seq)?;
    for c in clips {
        match spine.position(*c) {
            Some(i) => {
                if let Elem::Clip { item, .. } = &mut spine.elems[i] {
                    move_edge(item, edge, d, true);
                }
            }
            None => {
                if let Some((_, it)) = seq.find_item_mut(*c) {
                    move_edge(it, edge, d, true);
                }
            }
        }
    }
    finish(seq, &before, spine, Vec::new(), markers, ctx)?;
    Ok(d)
}

/// Place new clips. Those on the main track go in as one block at the cut nearest the earliest of
/// them, or, with `exact`, right at it, splitting the clip there (with its linked partners). Their
/// linked partners on other tracks follow them; every other clip lands where asked or on the next
/// free track, overwriting nothing. Returns the placed clips' ids.
pub fn place_items(seq: &mut Sequence, placements: Vec<(TrackId, TrackItem)>, exact: bool, markers: bool, ctx: &mut EditCtx) -> Result<Vec<ClipId>> {
    let main = main_track(seq).ok_or(EditError::Nothing)?;
    let ids: Vec<ClipId> = placements.iter().map(|p| p.1.id).collect();
    for (tid, _) in &placements {
        if seq.track(*tid).ok_or(EditError::NoTrack(*tid))?.locked {
            return Err(EditError::Locked);
        }
    }
    let (onto, others): (Vec<_>, Vec<_>) = placements.into_iter().partition(|p| p.0 == main);
    let Some(t) = onto.iter().map(|p| p.1.start).min() else {
        for (tid, item) in others {
            land(seq, main, tid, item, ctx)?;
        }
        return Ok(ids);
    };
    if exact && let Some(under) = seq.track(main).and_then(|tr| tr.item_at(t)).filter(|i| i.start < t) {
        let mut group = vec![under.id];
        if let Some(l) = under.link {
            group.extend(seq.all_tracks().flat_map(|tr| tr.items.iter()).filter(|i| i.link == Some(l) && i.id != under.id).map(|i| i.id));
        }
        razor_items(seq, &group, t, ctx);
    }
    let before = seq.clone();
    let mut spine = Spine::new(seq)?;
    let links: Vec<u64> = onto.iter().filter_map(|p| p.1.link).collect();
    let mut explicit = Vec::new();
    for (tid, item) in others {
        if item.link.is_some_and(|l| links.contains(&l)) {
            // a partner of a chain clip: it follows that clip from where it was asked to go
            let tr = seq.track_mut(tid).ok_or(EditError::NoTrack(tid))?;
            place(tr, item);
        } else {
            explicit.push((tid, item));
        }
    }
    let mut onto: Vec<TrackItem> = onto.into_iter().map(|p| p.1).collect();
    onto.sort_by_key(|i| i.start);
    let at = spine.slot(t);
    spine.elems.splice(at..at, onto.into_iter().map(|item| Elem::Clip { item: Box::new(item), orig: None }));
    finish(seq, &before, spine, explicit, markers, ctx)?;
    Ok(ids)
}

/// Close up the chain and bring everything else along: write the main track from `spine`, move the
/// clips on other tracks (as they are in `seq`, minus the ones the edit removed), the captions
/// and, with `markers`, the sequence markers to their stretches, then land `explicit`.
fn finish(seq: &mut Sequence, before: &Sequence, spine: Spine, explicit: Vec<(TrackId, TrackItem)>, markers: bool, ctx: &mut EditCtx) -> Result<()> {
    let layout = spine.layout();
    let main = spine.track;
    let before_starts: HashMap<ClipId, Tick> = before.all_tracks().flat_map(|t| t.items.iter().map(|i| (i.id, i.start))).collect();
    // every clip that hangs on the chain comes off its track, to land again
    let mut followers: Vec<(TrackId, TrackItem)> = Vec::new();
    for tr in seq.all_tracks_mut().filter(|t| t.id != main && !t.locked) {
        let mut stay = Vec::with_capacity(tr.items.len());
        for mut it in tr.items.drain(..) {
            match spine.anchor(before_starts.get(&it.id).copied(), it.link) {
                Some(i) => {
                    it.start = spine.landing(&layout, i, it.start);
                    followers.push((tr.id, it));
                }
                None => stay.push(it),
            }
        }
        tr.items = stay;
    }
    let tr = seq.track_mut(main).ok_or(EditError::NoTrack(main))?;
    tr.items = spine
        .elems
        .iter()
        .zip(&layout)
        .filter_map(|(e, at)| match e {
            Elem::Clip { item, .. } => Some(TrackItem { start: *at, ..(**item).clone() }),
            Elem::Gap { .. } => None,
        })
        .collect();
    for (tid, item) in explicit {
        land(seq, main, tid, item, ctx)?;
    }
    followers.sort_by_key(|f| f.1.start);
    for (tid, item) in followers {
        land(seq, main, tid, item, ctx)?;
    }
    for ct in seq.caption_tracks.iter_mut().filter(|c| !c.locked && c.sync_lock) {
        for cap in &mut ct.captions {
            if let Some(i) = spine.anchor(Some(cap.start), None) {
                cap.start = spine.landing(&layout, i, cap.start);
            }
        }
        ct.captions.sort_by_key(|c| c.start);
        // two captions that close in on each other keep their order and do not overlap
        let mut end = Tick::ZERO;
        for cap in &mut ct.captions {
            cap.start = cap.start.max(end);
            end = cap.end();
        }
    }
    if markers {
        for m in &mut seq.markers {
            if let Some(i) = spine.anchor(Some(m.start), None) {
                m.start = spine.landing(&layout, i, m.start);
            }
        }
        seq.markers.sort_by_key(|m| m.start);
    }
    for tr in seq.all_tracks_mut() {
        tr.sort();
    }
    transitions_follow_cuts(before, seq);
    seq.check().map_err(EditError::Other)
}

/// Put `item` on `want`, or, if material is in the way there, on the nearest free track of the same
/// kind (later tracks first), never on the main track or a locked one; with no free track, on a new
/// one. Returns the track it went on.
fn land(seq: &mut Sequence, main: TrackId, want: TrackId, item: TrackItem, ctx: &mut EditCtx) -> Result<TrackId> {
    let want_track = seq.track(want).ok_or(EditError::NoTrack(want))?;
    let (kind, channels) = (want_track.kind, want_track.channels);
    let tracks: Vec<(TrackId, bool)> = seq.tracks(kind).iter().map(|t| (t.id, t.locked)).collect();
    let from = tracks.iter().position(|t| t.0 == want).unwrap_or(0);
    let order = std::iter::once(from).chain(from + 1..tracks.len()).chain((0..from).rev());
    let range = item.range();
    for i in order {
        let (id, locked) = tracks[i];
        if locked || id == main {
            continue;
        }
        if let Some(tr) = seq.track_mut(id)
            && track_range_empty(tr, range)
        {
            place(tr, item);
            return Ok(id);
        }
    }
    let id = TrackId(ctx.alloc());
    let list = seq.tracks_mut(kind);
    let prefix = if kind == TrackKind::Video { "Video" } else { "Audio" };
    let mut tr = Track::new(id, kind, format!("{prefix} {}", list.len() + 1));
    tr.channels = channels;
    place(&mut tr, item);
    list.push(tr);
    Ok(id)
}

#[cfg(test)]
#[path = "main_track_tests.rs"]
mod tests;
