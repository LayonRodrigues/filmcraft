use super::*;
use filmcraft_project::{Caption, CaptionFormat, CaptionTrack, ItemId, Label, Project, SequenceSettings};
use filmcraft_time::FrameRate;

const R: FrameRate = FrameRate::FPS_24;

fn f(n: i64) -> Tick {
    R.tick_of(n)
}

fn media(_: ItemId) -> Option<Tick> {
    Some(f(1000))
}

struct Fx {
    seq: Sequence,
    next: u64,
}

impl Fx {
    fn new() -> Self {
        let mut p = Project::new("t");
        let s = p.new_sequence("s", SequenceSettings { frame_rate: R, ..Default::default() }, 3, 2, None);
        let mut seq = p.sequence(s).unwrap().clone();
        seq.main_track_mode = true;
        Self { seq, next: 10_000 }
    }
    fn run<T>(&mut self, edit: impl FnOnce(&mut Sequence, &mut EditCtx) -> T) -> T {
        let mut n = self.next;
        let mut ctx = EditCtx { next_id: &mut n, media_duration: &media, media_start: &|_| Tick::ZERO, min_duration: f(1) };
        let r = edit(&mut self.seq, &mut ctx);
        self.next = n;
        r
    }
    fn v(&self, i: usize) -> TrackId {
        self.seq.video_tracks[i].id
    }
    fn a(&self, i: usize) -> TrackId {
        self.seq.audio_tracks[i].id
    }
    fn item(&mut self, start: i64, dur: i64, src_in: i64) -> TrackItem {
        self.next += 1;
        TrackItem {
            custom_label_color: None,
            id: ClipId(self.next),
            item: ItemId(1),
            name: format!("c{}", self.next),
            label: Label::Iris,
            start: f(start),
            duration: f(dur),
            source_in: f(src_in),
            speed: 1.0,
            reverse: false,
            enabled: true,
            link: None,
            group: None,
            effects: vec![],
            markers: vec![],
            gain_db: 0.0,
            frame_hold: None,
            scale_to_frame: false,
            essential: None,
            multicam: None,
            time_interpolation: Default::default(),
            maintain_pitch: false,
            hold_filters: false,
            field_options: None,
            source_channels: Vec::new(),
            audio_stream: 0,
            graphic: None,
        }
    }
    fn put(&mut self, track: TrackId, start: i64, dur: i64) -> ClipId {
        let it = self.item(start, dur, 100);
        let id = it.id;
        self.seq.track_mut(track).unwrap().items.push(it);
        self.seq.track_mut(track).unwrap().sort();
        id
    }
    /// A clip on V1 with its sound on A1, linked.
    fn put_av(&mut self, start: i64, dur: i64) -> (ClipId, ClipId) {
        let (v, a) = (self.put(self.v(0), start, dur), self.put(self.a(0), start, dur));
        self.next += 1;
        let l = self.next;
        for c in [v, a] {
            self.seq.find_item_mut(c).unwrap().1.link = Some(l);
        }
        (v, a)
    }
    fn at(&self, c: ClipId) -> (TrackId, i64, i64) {
        let (t, i) = self.seq.find_item(c).unwrap();
        (t, R.frame_at(i.start), R.frame_at(i.duration))
    }
    fn start(&self, c: ClipId) -> i64 {
        self.at(c).1
    }
    fn main_spans(&self) -> Vec<(i64, i64)> {
        self.seq.video_tracks[0].items.iter().map(|i| (R.frame_at(i.start), R.frame_at(i.end()))).collect()
    }
}

#[test]
fn deleting_a_main_clip_closes_its_time_and_the_clips_on_it_ride_along() {
    let mut x = Fx::new();
    let (a, _) = x.put_av(0, 10);
    let (b, b_snd) = x.put_av(10, 10);
    let (c, c_snd) = x.put_av(20, 10);
    let title = x.put(x.v(1), 24, 4);
    let c_before = x.start(c);
    x.run(|q, ctx| delete(q, &[b, b_snd], false, ctx)).unwrap();
    assert!(x.seq.find_item(b).is_none() && x.seq.find_item(b_snd).is_none());
    assert_eq!(x.start(c), x.start(a) + 10, "C closes up onto A");
    assert!(x.start(c) < c_before);
    assert_eq!(x.start(c_snd), x.start(c), "C's sound stays with it");
    assert_eq!(x.start(title) - x.start(c), 4, "the title keeps its place on C");
}

#[test]
fn a_clip_whose_main_clip_goes_stays_where_that_clip_was() {
    let mut x = Fx::new();
    x.put_av(0, 10);
    let (b, b_snd) = x.put_av(10, 10);
    x.put_av(20, 10);
    let broll = x.put(x.v(1), 12, 4);
    x.run(|q, ctx| delete(q, &[b, b_snd], false, ctx)).unwrap();
    assert_eq!(x.start(broll), 12, "nothing before it changed, so it stays");
}

#[test]
fn moving_a_main_clip_reorders_the_chain_without_gaps() {
    let mut x = Fx::new();
    let (a, a_snd) = x.put_av(0, 10);
    let (b, _) = x.put_av(10, 10);
    let (c, _) = x.put_av(20, 10);
    let on_a = x.put(x.v(1), 3, 2);
    let main = x.v(0);
    let a1 = x.a(0);
    // A dropped late on C (and its sound, as the linked move lists it, somewhere else)
    x.run(|q, ctx| move_items(q, &[(a, main, f(27)), (a_snd, a1, f(27))], false, ctx)).unwrap();
    assert_eq!(x.main_spans(), vec![(0, 10), (10, 20), (20, 30)], "the chain stays closed");
    assert!(x.start(b) < x.start(c) && x.start(c) < x.start(a), "A went after C");
    assert_eq!(x.start(a_snd), x.start(a), "A's sound follows A");
    assert_eq!(x.start(on_a) - x.start(a), 3, "a clip on A goes with A");
}

#[test]
fn a_clip_dropped_on_the_first_half_of_another_goes_before_it() {
    let mut x = Fx::new();
    let (a, _) = x.put_av(0, 10);
    let (b, _) = x.put_av(10, 10);
    let (c, _) = x.put_av(20, 10);
    let main = x.v(0);
    x.run(|q, ctx| move_items(q, &[(c, main, f(12))], false, ctx)).unwrap();
    assert!(x.start(a) < x.start(c) && x.start(c) < x.start(b));
}

#[test]
fn a_clip_moved_off_the_main_track_closes_the_chain_behind_it() {
    let mut x = Fx::new();
    let (a, _) = x.put_av(0, 10);
    let b = x.put(x.v(0), 10, 10);
    let (c, _) = x.put_av(20, 10);
    let v2 = x.v(1);
    x.run(|q, ctx| move_items(q, &[(b, v2, f(5))], false, ctx)).unwrap();
    assert_eq!(x.at(b).0, v2);
    assert_eq!(x.start(c), x.start(a) + 10);
}

#[test]
fn trimming_a_main_clip_pushes_and_pulls_what_follows() {
    let mut x = Fx::new();
    let (a, a_snd) = x.put_av(0, 10);
    let (b, b_snd) = x.put_av(10, 10);
    let title = x.put(x.v(1), 15, 2);
    let b_end = x.start(b) + 10;
    let d = x.run(|q, ctx| trim(q, &[a, a_snd], Edge::Out, f(5), false, ctx)).unwrap();
    assert_eq!(d, f(5));
    assert_eq!(x.start(b), 15, "B moves out by the trim");
    assert_eq!(x.start(b_snd), x.start(b));
    assert_eq!(x.start(title) - x.start(b), 5, "the title stays on its frame of B");
    x.run(|q, ctx| trim(q, &[a, a_snd], Edge::Out, f(-8), false, ctx)).unwrap();
    assert!(x.start(b) + 10 < b_end, "a shorter A pulls B in");
    assert_eq!(x.main_spans(), vec![(0, 7), (7, 17)]);
}

#[test]
fn a_shorter_head_keeps_the_clips_on_their_frames() {
    let mut x = Fx::new();
    x.put_av(0, 10);
    let (b, b_snd) = x.put_av(10, 10);
    let title = x.put(x.v(1), 16, 2);
    let frame = |x: &Fx| x.seq.find_item(b).unwrap().1.source_time_at(x.seq.find_item(title).unwrap().1.start);
    let shown = frame(&x);
    x.run(|q, ctx| trim(q, &[b, b_snd], Edge::In, f(4), false, ctx)).unwrap();
    assert_eq!(x.start(b), 10, "B still starts where A ends");
    assert_eq!(x.start(b_snd), 10);
    assert_eq!(frame(&x), shown, "the title still sits on the same frame of B");
}

#[test]
fn placing_on_the_main_track_inserts_at_the_nearest_cut_and_never_splits_other_tracks() {
    let mut x = Fx::new();
    let (a, _) = x.put_av(0, 10);
    let (b, _) = x.put_av(10, 10);
    let music = x.put(x.a(1), 0, 20);
    let title = x.put(x.v(1), 12, 3);
    let new = x.item(13, 6, 0);
    let id = new.id;
    let main = x.v(0);
    x.run(|q, ctx| place_items(q, vec![(main, new)], false, false, ctx)).unwrap();
    assert_eq!(x.start(id), 10, "13 is nearer B's start than its end");
    assert_eq!(x.start(b), 16);
    assert_eq!(x.start(a), 0);
    assert_eq!(x.at(music).2, 20, "the music under the chain is not cut");
    assert_eq!(x.start(title) - x.start(b), 2, "the title stays on B");
}

#[test]
fn an_exact_insert_splits_the_main_clip_and_its_sound() {
    let mut x = Fx::new();
    let (a, a_snd) = x.put_av(0, 20);
    let new = x.item(8, 4, 0);
    let id = new.id;
    let main = x.v(0);
    x.run(|q, ctx| place_items(q, vec![(main, new)], true, false, ctx)).unwrap();
    assert_eq!(x.main_spans(), vec![(0, 8), (8, 12), (12, 24)]);
    assert_eq!(x.start(id), 8);
    assert_eq!(x.at(a).2, 8);
    assert_eq!(x.at(a_snd).2, 8, "the sound splits with the picture");
    let audio: Vec<i64> = x.seq.audio_tracks[0].items.iter().map(|i| R.frame_at(i.start)).collect();
    assert_eq!(audio, vec![0, 12], "the sound's second half moves with the picture's");
}

#[test]
fn followers_that_would_land_on_material_take_another_track() {
    let mut x = Fx::new();
    let (a, a_snd) = x.put_av(0, 10);
    let (b, _) = x.put_av(10, 10);
    let first = x.put(x.v(1), 2, 6);
    // past the end of the chain: it stays put
    let fixed = x.put(x.v(1), 30, 10);
    let late = x.put(x.v(1), 12, 6);
    let v2 = x.v(1);
    x.run(|q, ctx| delete(q, &[a, a_snd], false, ctx)).unwrap();
    assert_eq!(x.start(fixed), 30);
    assert_eq!(x.start(late) - x.start(b), 2, "it keeps its place on B");
    // the clip on A stays where A was, and B's clip lands on it: one of them moves up a track
    assert_ne!(x.at(late).0, x.at(first).0);
    assert!(x.at(first).0 == v2 || x.at(late).0 == v2);
    x.seq.check().unwrap();
}

#[test]
fn locked_tracks_and_captions() {
    let mut x = Fx::new();
    x.put_av(0, 10);
    let (b, b_snd) = x.put_av(10, 10);
    x.put_av(20, 10);
    let v3 = x.v(2);
    let locked = x.put(v3, 25, 2);
    x.seq.track_mut(v3).unwrap().locked = true;
    let ct = TrackId(1);
    let mut track = CaptionTrack::new(ct, "Subtitles".into(), CaptionFormat::Subtitle);
    track.captions.push(Caption { id: ClipId(2), start: f(22), duration: f(3), text: "hi".into(), speaker: None, cue_id: None, settings: String::new() });
    x.seq.caption_tracks.push(track);
    x.run(|q, ctx| delete(q, &[b, b_snd], false, ctx)).unwrap();
    assert_eq!(x.start(locked), 25, "a locked track does not move");
    assert_eq!(R.frame_at(x.seq.caption_tracks[0].captions[0].start), 12, "the caption follows its clip");
}

#[test]
fn closing_a_gap_on_the_main_track() {
    let mut x = Fx::new();
    x.put_av(0, 10);
    let (b, b_snd) = x.put_av(15, 10);
    x.run(|q, ctx| close_gap(q, f(12), false, ctx)).unwrap();
    assert_eq!(x.start(b), 10);
    assert_eq!(x.start(b_snd), 10);
}

#[test]
fn gaps_on_the_main_track_stay_through_other_edits() {
    let mut x = Fx::new();
    let (a, a_snd) = x.put_av(0, 10);
    let (b, _) = x.put_av(15, 10);
    x.run(|q, ctx| trim(q, &[a, a_snd], Edge::Out, f(-2), false, ctx)).unwrap();
    assert_eq!(x.start(b), 13, "the five-frame gap moves with the cut");
}
