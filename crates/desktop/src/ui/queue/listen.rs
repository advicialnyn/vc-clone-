use super::{Item, Status};
use crate::engine::EngineMsg;
use crate::engine::path::FullPath;
use crate::engine::protocol;
use crate::i18n::{t, tf};
use crate::state::AppState;
use crate::ui::components::Tone;
use crate::ui::{errors, history, playbar, shell, speak};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Debug, PartialEq)]
pub enum Next {
    File(u64),
    Live(u64),
    /// The next item has no sound to play yet.
    Wait,
    Nothing,
}

pub fn next_after(items: &[Item], cursor: Option<u64>, live_ready: bool) -> Next {
    let from = cursor.and_then(|id| items.iter().position(|i| i.id == id)).map_or(0, |at| at + 1);
    let next = items[from..].iter().find(|i| !matches!(i.status, Status::Failed | Status::Stopped));
    match next.map(|i| (i.status, i.id)) {
        None => Next::Nothing,
        Some((Status::Done, id)) => Next::File(id),
        Some((Status::Running, id)) if live_ready => Next::Live(id),
        Some(_) => Next::Wait,
    }
}

/// The queue chooses what plays next.
pub fn follows(s: &AppState) -> bool {
    s.settings.autoplay && s.playbar.listening
}

pub fn advance(s: &mut AppState) {
    while follows(s) && playbar::free(s) && s.queue.play_req.is_none() {
        let ready = speak::live_parts(s).is_some_and(|(.., ready)| ready);
        match next_after(&s.queue.items, s.queue.cursor, ready) {
            Next::File(id) if !play_file(s, id) => {}
            Next::Live(_) => return play_live(s),
            _ => return,
        }
    }
}

/// The user turned autoplay on or off.
pub fn on_autoplay(s: &mut AppState) {
    if s.settings.autoplay {
        s.playbar.listening = true;
        advance(s);
    } else {
        s.queue.play_req = None;
    }
}

/// The user chose this item.
pub fn pick(s: &mut AppState, id: u64) {
    if in_player(s, id) {
        playbar::toggle_pause(s);
        return;
    }
    let Some(at) = s.queue.items.iter().position(|i| i.id == id) else { return };
    let status = s.queue.items[at].status;
    if !matches!(status, Status::Done | Status::Running) {
        return;
    }
    s.playbar.listening = true;
    s.queue.cursor = at.checked_sub(1).map(|before| s.queue.items[before].id);
    if status == Status::Done {
        if !play_file(s, id) {
            advance(s);
        }
    } else if speak::live_parts(s).is_some_and(|(_, parts, ..)| !parts.is_empty()) {
        play_live(s);
    } else if s.settings.autoplay {
        // It has no sound yet: a free player starts it as soon as enough is made.
        playbar::stop(s);
    }
}

/// The player's track is this item, and not what an earlier try of it left.
fn in_player(s: &AppState, id: u64) -> bool {
    let play = s.queue.get(id).and_then(|i| i.play.as_ref());
    s.playbar
        .now
        .as_ref()
        .filter(|n| n.item == Some(id))
        .is_some_and(|n| n.status == playbar::Status::Playing || play.is_none_or(|play| *play == n.path))
}

fn play_live(s: &mut AppState) {
    let Some((id, parts, loaded, _)) = speak::live_parts(s) else { return };
    let parts = parts.to_vec();
    s.queue.cursor = Some(id);
    let title = title(s, id);
    if let Err(e) = playbar::attach(s, id, &parts, title, loaded) {
        shell::toast(s, Tone::Warning, e);
    }
}

fn title(s: &AppState, id: u64) -> String {
    s.queue.get(id).map(|i| speak::one_line(&i.text)).unwrap_or_default()
}

/// False when the item's file is gone; the item is then removed.
fn play_file(s: &mut AppState, id: u64) -> bool {
    let Some(item) = s.queue.get(id) else { return false };
    if let Some(play) = item.play.clone().filter(|play| history::playable_now(play)) {
        play_wav(s, id, play);
        return true;
    }
    let file = item.path.as_ref().and_then(|path| FullPath::full(path).ok()).filter(|file| file.is_file());
    let Some(file) = file else {
        drop_deleted(s, id);
        return false;
    };
    if s.queue.play_req.is_some_and(|(_, of)| of == id) {
        return true;
    }
    let (method, params) = protocol::outputs_play(&file);
    match shell::request(s, method, params) {
        Some(req) => s.queue.play_req = Some((req, id)),
        None => shell::toast(s, Tone::Danger, shell::engine_down(s, t("history.play_no_engine"))),
    }
    true
}

fn play_wav(s: &mut AppState, id: u64, play: PathBuf) {
    s.queue.cursor = Some(id);
    let title = title(s, id);
    if let Err(e) = playbar::play_item(s, id, &play, title) {
        shell::toast(s, Tone::Danger, e);
    }
}

fn drop_deleted(s: &mut AppState, id: u64) {
    s.queue.remove(id);
    shell::toast(s, Tone::Warning, t("history.file_deleted"));
}

/// A track ended.
pub fn on_ended(s: &mut AppState) {
    if s.playbar.now.as_ref().is_some_and(|n| n.item.is_some()) {
        advance(s);
    }
}

/// The answer to `outputs.play`.
pub fn on_engine(s: &mut AppState, msg: &EngineMsg) {
    let (id, result) = match msg {
        EngineMsg::Ready(_) | EngineMsg::Exited { .. } => {
            s.queue.play_req = None;
            return;
        }
        EngineMsg::Response { id, result } => (id, result),
        EngineMsg::Event(_) => return,
    };
    let Some((_, item)) = s.queue.play_req.take_if(|(req, _)| req == id) else { return };
    if s.queue.get(item).is_none() {
        advance(s);
        return;
    }
    let failed = match result {
        Ok(v) => {
            let play = v.get("path_play").and_then(Value::as_str).map(PathBuf::from);
            if let Some(play) = play.filter(|play| history::playable_now(play)) {
                s.queue.change(item, |i| i.play = Some(play.clone()));
                play_wav(s, item, play);
                return;
            }
            t("history.play_failed_retry")
        }
        Err(e) if e.code == "not_found" => {
            drop_deleted(s, item);
            advance(s);
            return;
        }
        Err(e) => tf("history.play_failed", &[("why", &errors::say_or(e, &t("history.try_again")))]),
    };
    s.queue.cursor = Some(item);
    shell::toast(s, Tone::Danger, failed);
}

#[cfg(test)]
pub(in crate::ui) const ASKED: &[shell::Asked] = &[shell::Asked {
    what: "an item of the queue to play",
    ask: |s| s.queue.play_req = Some((7, 1)),
    asks: |s| s.queue.play_req.is_some(),
    waits: None,
}];

#[cfg(test)]
mod tests {
    use super::super::{QueueState, Status, add, pump, store};
    use super::*;
    use crate::engine::protocol::{EngineError, Event};
    use crate::ui::settings;
    use crate::ui::shell::EngineStatus;
    use serde_json::{Value, json};

    fn item(id: u64, status: Status) -> Item {
        Item {
            id,
            kind: Default::default(),
            status,
            added: 0.0,
            text: format!("text {id}"),
            voice_id: String::new(),
            voice: String::new(),
            lang: String::new(),
            preset: String::new(),
            params: json!({}),
            starts: 0,
            path: None,
            play: None,
            duration_s: 0.0,
            elapsed_s: None,
            personal: false,
            error: None,
        }
    }

    fn file(items: Vec<Item>) -> store::File {
        let next_id = items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
        store::File { version: 1, paused: false, next_id, items }
    }

    #[test]
    fn the_next_item_is_the_first_with_sound_after_the_cursor() {
        use Status::*;
        let items = [item(1, Done), item(2, Failed), item(3, Done), item(4, Running), item(5, Waiting)];
        assert_eq!(next_after(&items, None, false), Next::File(1));
        assert_eq!(next_after(&items, Some(1), false), Next::File(3), "a failed item is skipped");
        assert_eq!(next_after(&items, Some(3), true), Next::Live(4));
        assert_eq!(next_after(&items, Some(3), false), Next::Wait, "not enough is buffered yet");
        assert_eq!(next_after(&items, Some(4), true), Next::Wait, "the next one has not started");
        assert_eq!(next_after(&items[..3], Some(3), false), Next::Nothing);
        assert_eq!(next_after(&items, Some(99), false), Next::File(1), "an unknown cursor counts as none");
    }

    #[test]
    fn old_results_do_not_start_by_themselves_after_a_restart() {
        let mut q = QueueState::default();
        q.load(file(vec![item(1, Status::Done), item(2, Status::Done)]));
        assert_eq!(next_after(&q.items, q.cursor, false), Next::Nothing);
    }

    #[test]
    fn items_still_waiting_at_a_restart_are_played_when_they_are_made() {
        let mut q = QueueState::default();
        q.load(file(vec![item(1, Status::Done), item(2, Status::Waiting), item(3, Status::Waiting)]));
        assert_eq!((q.cursor, next_after(&q.items, q.cursor, false)), (Some(1), Next::Wait));
        q.items[1].status = Status::Done;
        assert_eq!(next_after(&q.items, q.cursor, false), Next::File(2));
    }

    #[test]
    fn pausing_stops_the_queue_from_choosing_and_picking_brings_it_back() {
        let mut s = AppState::default();
        assert!(follows(&s));
        playbar::scene_now(&mut s, "/o/a.wav", "a", "a", playbar::Source::Speak, playbar::Status::Playing, 1.0, 9.0);
        s.playbar.now.as_mut().unwrap().item = Some(1);
        playbar::toggle_pause(&mut s);
        assert!(!follows(&s));
        s.queue.load(file(vec![item(1, Status::Done)]));
        pick(&mut s, 1);
        assert!(follows(&s));
        assert_eq!(s.playbar.now.as_ref().unwrap().status, playbar::Status::Playing);
    }

    #[test]
    fn autoplay_off_means_nothing_follows() {
        let mut s = AppState::default();
        settings::set_autoplay(&mut s, false);
        assert!(!follows(&s));
    }

    #[test]
    fn removing_the_item_at_the_cursor_moves_the_cursor_back() {
        let mut q = QueueState::default();
        q.load(file(vec![item(1, Status::Done), item(2, Status::Done), item(3, Status::Done)]));
        q.cursor = Some(2);
        q.remove(2);
        assert_eq!(q.cursor, Some(1));
        q.clear_finished();
        assert_eq!(q.cursor, None);
    }

    #[test]
    fn an_item_that_is_made_again_is_ahead_of_the_cursor_again() {
        let mut q = QueueState::default();
        q.load(file(vec![item(1, Status::Done), item(2, Status::Failed), item(3, Status::Waiting)]));
        q.cursor = Some(2);
        q.retry(2);
        assert_eq!(q.cursor, Some(1), "item 3 comes next, then item 2");
        q.started(3);
        q.cursor = Some(3);
        q.interrupted(3, "stopped".into());
        assert_eq!(q.cursor, Some(1));
    }

    #[test]
    fn a_deleted_file_removes_the_item_and_says_so() {
        let mut s = AppState::default();
        let mut gone = item(1, Status::Done);
        (gone.path, gone.play) = (Some("/nowhere/a.mp3".into()), Some("/nowhere/a.mp3".into()));
        s.queue.load(file(vec![gone]));
        pick(&mut s, 1);
        assert!(s.queue.items.is_empty());
        assert_eq!(s.shell.toasts.len(), 1);
    }

    /// An empty file on disk: the tests' player opens nothing.
    struct Made(std::path::PathBuf);

    impl Made {
        fn new(name: &str) -> Made {
            let path = std::env::temp_dir().join(format!("mimvox-listen-{}-{name}", std::process::id()));
            std::fs::write(&path, "").unwrap();
            Made(path)
        }
    }

    impl Drop for Made {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn done(id: u64, made: &Made) -> Item {
        Item { path: Some(made.0.clone()), play: Some(made.0.clone()), ..item(id, Status::Done) }
    }

    fn app() -> AppState {
        let mut s = AppState::default();
        s.shell.asked = Some(Vec::new());
        s.shell.set_engine(EngineStatus::Ready { device: None, tts: Some("ready".into()), rvc: Some("ready".into()) });
        s.playbar.opened = Some(Vec::new());
        s
    }

    fn hear(s: &mut AppState, msg: &EngineMsg) {
        speak::on_engine(s, msg);
        on_engine(s, msg);
    }

    fn answer(s: &mut AppState, result: Result<Value, EngineError>) {
        let id = s.shell.asked.as_ref().unwrap().len() as u64;
        hear(s, &EngineMsg::Response { id, result });
    }

    fn event(s: &mut AppState, job: &str, name: &str, data: Value) {
        hear(s, &EngineMsg::Event(Event { event: name.into(), job: Some(job.into()), data }));
    }

    fn begin(s: &mut AppState, job: &str) {
        assert!(pump(s));
        answer(s, Ok(json!({ "job": job })));
    }

    fn chunk(s: &mut AppState, job: &str, path: &str, of: usize) {
        event(s, job, "tts.chunk", json!({ "path": path, "duration_s": 10.0, "segments": of, "rtf": 0.1 }));
    }

    fn finish(s: &mut AppState, job: &str, made: &Made) {
        event(s, job, "tts.done", json!({ "path": made.0, "path_play": made.0, "duration_s": 10.0 }));
    }

    fn end_track(s: &mut AppState) {
        s.playbar.now.as_mut().unwrap().status = playbar::Status::Ended;
        on_ended(s);
    }

    fn now(s: &AppState) -> Option<(u64, bool)> {
        s.playbar.now.as_ref().and_then(|n| Some((n.item?, n.live)))
    }

    fn opened(s: &AppState) -> Vec<String> {
        s.playbar.opened.iter().flatten().map(|p| p.to_string_lossy().into_owned()).collect()
    }

    fn new(text: &str) -> super::super::New {
        super::super::tests::new(text)
    }

    #[test]
    fn three_texts_play_one_after_another() {
        let (a, b) = (Made::new("three-a.wav"), Made::new("three-b.wav"));
        let mut s = app();
        for text in ["a", "b", "c"] {
            add(&mut s, new(text));
        }
        begin(&mut s, "j1");
        chunk(&mut s, "j1", "a0", 2);
        assert_eq!(now(&s), Some((1, true)));
        chunk(&mut s, "j1", "a1", 2);
        assert_eq!(opened(&s), ["a0", "a1"]);
        finish(&mut s, "j1", &a);
        assert_eq!(now(&s), Some((1, false)));
        begin(&mut s, "j2");
        chunk(&mut s, "j2", "b0", 1);
        finish(&mut s, "j2", &b);
        begin(&mut s, "j3");
        chunk(&mut s, "j3", "c0", 2);
        assert_eq!((now(&s), opened(&s).len()), (Some((1, false)), 2), "nothing cuts the first one off");
        end_track(&mut s);
        assert_eq!(now(&s), Some((2, false)));
        assert_eq!(s.playbar.now.as_ref().unwrap().path, b.0);
        chunk(&mut s, "j3", "c1", 2);
        end_track(&mut s);
        assert_eq!(now(&s), Some((3, true)));
        assert_eq!(opened(&s)[3..], ["c0", "c1"]);
    }

    #[test]
    fn a_new_item_lets_the_playlist_go_on_and_cuts_off_only_when_nothing_is_left() {
        let (a, b) = (Made::new("new-a.wav"), Made::new("new-b.wav"));
        let mut s = app();
        s.queue.load(file(vec![done(1, &a), done(2, &b)]));
        pick(&mut s, 1);
        add(&mut s, new("c"));
        assert_eq!(now(&s), Some((1, false)));
        begin(&mut s, "j3");
        chunk(&mut s, "j3", "c0", 1);
        end_track(&mut s);
        assert_eq!(now(&s), Some((2, false)));
        end_track(&mut s);
        assert_eq!(now(&s), Some((3, true)));
        finish(&mut s, "j3", &a);

        s.settings.autoplay = false;
        add(&mut s, new("d"));
        assert_eq!(now(&s), Some((3, false)), "made in silence");
        s.queue.remove(4);
        s.settings.autoplay = true;
        add(&mut s, new("e"));
        assert!(s.playbar.now.is_none());
    }

    #[test]
    fn a_paused_player_stays_paused_until_the_user_resumes_it() {
        let (a, b) = (Made::new("paused-a.wav"), Made::new("paused-b.wav"));
        let mut s = app();
        add(&mut s, new("a"));
        add(&mut s, new("b"));
        begin(&mut s, "j1");
        chunk(&mut s, "j1", "a0", 1);
        playbar::toggle_pause(&mut s);
        finish(&mut s, "j1", &a);
        begin(&mut s, "j2");
        chunk(&mut s, "j2", "b0", 1);
        finish(&mut s, "j2", &b);
        let n = s.playbar.now.as_ref().unwrap();
        assert_eq!((n.item, n.status), (Some(1), playbar::Status::Paused));
        playbar::toggle_pause(&mut s);
        end_track(&mut s);
        assert_eq!(now(&s), Some((2, false)));
    }

    #[test]
    fn a_closed_player_stays_closed_until_a_new_lone_item() {
        let a = Made::new("closed-a.wav");
        let mut s = app();
        add(&mut s, new("a"));
        begin(&mut s, "j1");
        chunk(&mut s, "j1", "a0", 2);
        playbar::close(&mut s);
        chunk(&mut s, "j1", "a1", 2);
        finish(&mut s, "j1", &a);
        assert!(s.playbar.now.is_none() && !follows(&s));
        add(&mut s, new("b"));
        begin(&mut s, "j2");
        chunk(&mut s, "j2", "b0", 1);
        assert_eq!(now(&s), Some((2, true)));
    }

    #[test]
    fn autoplay_turned_on_plays_what_is_ready() {
        let mut s = app();
        s.settings.autoplay = false;
        add(&mut s, new("a"));
        begin(&mut s, "j1");
        chunk(&mut s, "j1", "a0", 2);
        assert!(s.playbar.now.is_none());
        settings::set_autoplay(&mut s, true);
        assert_eq!(now(&s), Some((1, true)));
        settings::set_autoplay(&mut s, false);
        chunk(&mut s, "j1", "a1", 2);
        assert_eq!((now(&s), opened(&s).len()), (Some((1, true)), 2), "what plays goes on");
    }

    #[test]
    fn a_picked_item_plays_whatever_the_player_does() {
        let a = Made::new("picked-a.wav");
        let mut s = app();
        s.settings.autoplay = false;
        s.queue.load(file(vec![done(1, &a)]));
        add(&mut s, new("b"));
        begin(&mut s, "j2");
        chunk(&mut s, "j2", "b0", 3);
        pick(&mut s, 1);
        assert_eq!((now(&s), s.queue.cursor), (Some((1, false)), Some(1)));
        pick(&mut s, 2);
        assert_eq!((now(&s), s.queue.cursor), (Some((2, true)), Some(2)));
        event(&mut s, "j2", "tts.error", json!({ "code": "internal", "message": "No." }));
        pick(&mut s, 2);
        assert_eq!(s.playbar.now.as_ref().unwrap().status, playbar::Status::Paused, "a track in the player toggles");
    }

    #[test]
    fn an_item_made_again_does_not_play_what_its_last_try_left() {
        let a = Made::new("again-a.wav");
        let mut s = app();
        s.settings.autoplay = false;
        add(&mut s, new("a"));
        begin(&mut s, "j1");
        chunk(&mut s, "j1", "old", 3);
        pick(&mut s, 1);
        event(&mut s, "j1", "tts.error", json!({ "code": "internal", "message": "No." }));
        end_track(&mut s);
        s.queue.retry(1);
        begin(&mut s, "j2");
        finish(&mut s, "j2", &a);
        pick(&mut s, 1);
        assert_eq!(s.playbar.now.as_ref().unwrap().path, a.0);
    }

    #[test]
    fn the_playlist_skips_a_deleted_file() {
        let (a, c) = (Made::new("skip-a.wav"), Made::new("skip-c.wav"));
        let mut s = app();
        let gone = Item { path: Some("/nowhere/b.wav".into()), ..item(2, Status::Done) };
        s.queue.load(file(vec![done(1, &a), gone, done(3, &c)]));
        pick(&mut s, 1);
        end_track(&mut s);
        assert_eq!(now(&s), Some((3, false)));
        assert_eq!((s.queue.items.len(), s.shell.toasts.len()), (2, 1));
    }

    #[test]
    fn a_result_without_a_wav_is_asked_for_once_and_played() {
        let (a, wav) = (Made::new("ask-a.mp3"), Made::new("ask-a.wav"));
        let mut s = app();
        s.queue.load(file(vec![done(1, &a), item(2, Status::Waiting)]));
        s.queue.cursor = None;
        advance(&mut s);
        advance(&mut s);
        assert_eq!(s.shell.asked.as_ref().unwrap(), &[("outputs.play".to_owned(), json!({ "path": a.0 }))]);
        assert!(s.playbar.now.is_none());
        answer(&mut s, Ok(json!({ "path_play": wav.0 })));
        assert_eq!((now(&s), s.queue.cursor), (Some((1, false)), Some(1)));
        assert_eq!(s.queue.get(1).unwrap().play.as_ref(), Some(&wav.0));
        assert!(s.queue.play_req.is_none());
    }

    #[test]
    fn an_answer_that_comes_after_the_player_was_stopped_plays_nothing() {
        let (a, wav) = (Made::new("late-a.mp3"), Made::new("late-a.wav"));
        let mut s = app();
        s.queue.load(file(vec![done(1, &a)]));
        pick(&mut s, 1);
        playbar::stop(&mut s);
        answer(&mut s, Ok(json!({ "path_play": wav.0 })));
        assert!(s.playbar.now.is_none());
    }

    #[test]
    fn an_item_removed_while_its_wav_is_made_is_passed() {
        let (a, wav, b) = (Made::new("removed-a.mp3"), Made::new("removed-a.wav"), Made::new("removed-b.wav"));
        let mut s = app();
        s.queue.load(file(vec![done(1, &a), done(2, &b)]));
        pick(&mut s, 1);
        s.queue.remove(1);
        answer(&mut s, Ok(json!({ "path_play": wav.0 })));
        assert_eq!(now(&s), Some((2, false)));
    }

    #[test]
    fn a_result_the_engine_cannot_play_is_said_and_passed() {
        let a = Made::new("bad-a.mp3");
        for (code, left) in [("not_found", 0), ("internal", 1)] {
            let mut s = app();
            s.queue.load(file(vec![done(1, &a)]));
            pick(&mut s, 1);
            answer(&mut s, Err(EngineError::new(code, "No.")));
            assert_eq!((s.queue.items.len(), s.shell.toasts.len()), (left, 1), "{code}");
            assert_eq!(next_after(&s.queue.items, s.queue.cursor, false), Next::Nothing);
        }
    }
}
