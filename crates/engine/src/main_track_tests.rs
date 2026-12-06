//! Sequence ▸ Main Track Mode through the commands: V1 closes up around deletes, moves, trims and
//! placements, and the clips on other tracks follow the V1 clip under them.

use crate::Session;
use filmcraft_project::{ClipId, ItemId};
use serde_json::json;

/// A sequence with three 2-second shots on V1 (each with its sound on A1), a title on V2 over the
/// third, and main track mode on.
fn chain() -> (Session, ItemId, Vec<ClipId>, ClipId) {
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    s.execute("file.newSequence", json!({"name": "Main track", "video": 2, "audio": 2})).unwrap();
    let item = s.project.items.values().find(|i| i.has_video() && i.has_audio() && i.as_media().is_some()).unwrap().id;
    let len = s.sequence_rate().tick_of(48).0;
    for n in 0..3 {
        s.execute("timeline.place", json!({"item": item.0, "frame": n * 48, "duration": len})).unwrap();
    }
    let still = s.project.items.values().find(|i| i.has_video() && !i.has_audio()).map(|i| i.id).unwrap_or(item);
    s.execute("timeline.place", json!({"item": still.0, "frame": 100, "duration": s.sequence_rate().tick_of(20).0, "track": "V2", "audio": false})).unwrap();
    let q = s.active_sequence().unwrap();
    let shots: Vec<ClipId> = q.video_tracks[0].items.iter().map(|i| i.id).collect();
    let title = q.video_tracks[1].items[0].id;
    s.execute("sequence.mainTrackMode", json!({"on": true})).unwrap();
    (s, item, shots, title)
}

fn start(s: &Session, c: ClipId) -> i64 {
    s.sequence_rate().frame_at(s.active_sequence().unwrap().find_item(c).unwrap().1.start)
}

fn v1(s: &Session) -> Vec<(i64, i64)> {
    let r = s.sequence_rate();
    s.active_sequence().unwrap().video_tracks[0].items.iter().map(|i| (r.frame_at(i.start), r.frame_at(i.end()))).collect()
}

#[test]
fn the_mode_is_one_undo_step_and_saved_with_the_sequence() {
    let (mut s, ..) = chain();
    assert!(s.active_sequence().unwrap().main_track_mode);
    s.execute("edit.undo", json!({})).unwrap();
    assert!(!s.active_sequence().unwrap().main_track_mode);
}

#[test]
fn clear_on_v1_closes_the_chain_and_the_title_follows() {
    let (mut s, _, shots, title) = chain();
    let gap_before = start(&s, title) - start(&s, shots[2]);
    s.execute("edit.clear", json!({"clips": [shots[1].0]})).unwrap();
    assert_eq!(v1(&s), vec![(0, 48), (48, 96)]);
    assert_eq!(start(&s, title) - start(&s, shots[2]), gap_before);
    let sound = s.active_sequence().unwrap().audio_tracks[0].items.iter().map(|i| s.sequence_rate().frame_at(i.start)).collect::<Vec<_>>();
    assert_eq!(sound, vec![0, 48], "the deleted shot's sound went with it and the rest closed up");
}

#[test]
fn off_the_mode_clear_leaves_a_gap() {
    let (mut s, _, shots, _) = chain();
    s.execute("sequence.mainTrackMode", json!({"on": false})).unwrap();
    s.execute("edit.clear", json!({"clips": [shots[1].0]})).unwrap();
    assert_eq!(v1(&s), vec![(0, 48), (96, 144)]);
}

#[test]
fn a_move_on_v1_reorders_and_a_trim_ripples() {
    let (mut s, _, shots, title) = chain();
    let tick = |f: i64, s: &Session| s.sequence_rate().tick_of(f).0;
    s.execute("timeline.move", json!({"moves": [{"clip": shots[2].0, "track": "V1", "time": tick(4, &s)}]})).unwrap();
    assert_eq!(v1(&s), vec![(0, 48), (48, 96), (96, 144)]);
    assert_eq!(start(&s, shots[2]), 0, "the third shot dropped near the start goes first");
    assert_eq!(start(&s, title), 100 - 96, "the title rides with it");
    s.execute("timeline.trim", json!({"clip": shots[2].0, "edge": "out", "mode": "regular", "deltaFrames": -8})).unwrap();
    assert_eq!(v1(&s), vec![(0, 40), (40, 88), (88, 136)], "even a regular trim closes up on V1");
}

#[test]
fn placing_on_v1_inserts_at_a_cut() {
    let (mut s, item, shots, _) = chain();
    let len = s.sequence_rate().tick_of(10).0;
    s.execute("timeline.place", json!({"item": item.0, "frame": 52, "duration": len})).unwrap();
    assert_eq!(v1(&s), vec![(0, 48), (48, 58), (58, 106), (106, 154)]);
    assert_eq!(start(&s, shots[1]), 58);
}
