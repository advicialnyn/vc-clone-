use super::{Accent, Item, New, Status};
use crate::engine::protocol::{NativeVoice, Quality};
use crate::i18n::{t, tf};
use crate::state::{AppState, Screen};
use crate::ui::components::{dropdown_chip, glass_edge, icon_button_if, icons};
use crate::ui::shell::{self, EngineStatus};
use crate::ui::theme::{self, Palette};
use crate::ui::{book, lang, licence, setuprun, speak};
use rune::{Align, El, ScrollSpec, Side, col, el};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::mem::replace;

/// HolosTTS is offered as a model of its own, as in Speak.
fn holos_offered(s: &AppState, lang: &str) -> bool {
    lang == "uk" && setuprun::has(s, "ukrainian")
}

/// The Model menu's id of what the item was added with.
fn chosen(s: &AppState, item: &Item) -> String {
    let model = item.params["model"].as_str().unwrap_or("auto");
    let holos = holos_offered(s, &item.lang)
        && speak::usable(s, "holos")
        && item.params["exact_stress"] == true
        && matches!(model, "auto" | "omnivoice");
    if holos { "holos".into() } else { model.to_owned() }
}

/// The model that made the item, else the one it was added with.
fn of_item(s: &AppState, item: &Item) -> String {
    item.made_by.clone().unwrap_or_else(|| chosen(s, item))
}

pub(super) fn name(s: &AppState, item: &Item) -> String {
    speak::model_label(s, &of_item(s, item))
}

/// The menu of models that is open, and the item it is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Menu {
    Change(u64),
    Again(u64),
}

fn can_change(item: &Item) -> bool {
    matches!(item.status, Status::Waiting | Status::Failed | Status::Stopped)
}

/// As in Speak, one model alone is no choice.
pub(super) fn has_chip(s: &AppState, item: &Item) -> bool {
    can_change(item) && (s.shell.speech_models.len() > 1 || holos_offered(s, &item.lang))
}

fn engine_off(s: &AppState) -> Option<String> {
    let off = matches!(s.shell.engine, EngineStatus::Stopped { .. } | EngineStatus::Unavailable { .. });
    off.then(|| shell::engine_down(s, t("speak.engine_not_running")))
}

/// Why the item's request cannot be built again.
fn no_voice(s: &AppState, item: &Item) -> Option<String> {
    if s.shell.voices.iter().any(|v| v.id == item.voice_id) {
        return None;
    }
    let known = matches!(s.shell.engine, EngineStatus::Ready { .. }) && !shell::voices_loading(s);
    engine_off(s).or_else(|| Some(if known { t("queue.voice_gone") } else { t("speak.wait_engine") }))
}

/// Why the model cannot be picked for text in `lang`.
fn greyed(s: &AppState, model: &str, lang: &str) -> Option<String> {
    licence::personal_only(s, licence::Item::Model(model)).or_else(|| {
        let model = s.shell.speech_models.iter().find(|m| m.id == model)?;
        let reads = model.languages.iter().any(|l| l == lang);
        (!reads).then(|| tf("queue.model_language", &[("model", &model.name), ("lang", &lang::name(lang))]))
    })
}

pub(super) fn chip(s: &AppState, p: Palette, item: &Item) -> El {
    let (id, label, why) = (item.id, name(s, item), no_voice(s, item));
    let said = tf("speak.model_chip", &[("model", &label)]);
    let open = move |s: &mut AppState| s.queue.menu = Some(Menu::Change(id));
    let chip = dropdown_chip(p, &format!("queue-model-{id}"), &icons::SPARKLE, &label, said, why.is_none(), open);
    match why {
        Some(why) => chip.aria_disabled(true).focusable(true).help(why),
        None => chip,
    }
}

/// What keeps Speak from adding a text keeps this item from being added again.
fn cannot_add(s: &AppState, item: &Item) -> Option<String> {
    let voice = s.shell.voices.iter().find(|v| v.id == item.voice_id);
    engine_off(s).or_else(|| no_voice(s, item)).or_else(|| licence::personal_only(s, licence::Item::Voice(voice?)))
}

pub(super) fn again_button(s: &AppState, p: Palette, item: &Item) -> El {
    let (id, why) = (item.id, cannot_add(s, item));
    let (can, help) = (why.is_none(), why.unwrap_or_else(|| t("queue.make_again")));
    icon_button_if(p, &format!("queue-again-{id}"), &icons::REFRESH, &help, can, move |s| {
        s.queue.menu = Some(Menu::Again(id));
    })
}

/// Speak's list of models, with HolosTTS where it is offered: first, or first of the greyed ones.
fn ids(s: &AppState, lang: &str) -> Vec<String> {
    let mut ids = speak::model_ids(s, lang);
    if holos_offered(s, lang) {
        let greyed = ids.iter().position(|id| !speak::usable(s, id)).unwrap_or(ids.len());
        ids.insert(if speak::usable(s, "holos") { 0 } else { greyed }, "holos".into());
    }
    ids
}

pub(in crate::ui) fn overlay(s: &AppState, p: Palette) -> Option<El> {
    let menu = s.queue.menu.filter(|_| s.screen == Screen::Queue)?;
    let (item, anchor) = match menu {
        Menu::Change(id) => (s.queue.get(id).filter(|item| can_change(item))?, format!("queue-model-{id}")),
        Menu::Again(id) => (s.queue.get(id).filter(|item| item.status == Status::Done)?, format!("queue-again-{id}")),
    };
    let now = of_item(s, item);
    let rows = ids(s, &item.lang).into_iter().map(|model| {
        let (key, on, picked) = (format!("queue-pick-{model}"), now == model, model.clone());
        let pick = move |s: &mut AppState| {
            s.queue.menu = None;
            match menu {
                Menu::Change(id) => change(s, id, &picked),
                Menu::Again(id) => again(s, id, &picked),
            }
        };
        let pick = greyed(s, &model, &item.lang).map_or(Ok(pick), Err);
        speak::model_item(s, p, key, &model, &item.lang, on, pick)
    });
    let scrim = el()
        .key("queue-menu-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut AppState| s.queue.menu = None);
    let panel = col()
        .key("queue-menu")
        .w(340.0)
        .padding(10.0)
        .radius(theme::radius::PANEL + 4.0)
        .fill(rune::oklcha(0.2, 0.03, 255.0, 0.97))
        .gradient(p.glass_top, p.glass_bottom)
        .border_gradient(1.0, p.rim_top, p.rim_bottom)
        .shadow(18.0, 50.0, p.shadow)
        .backdrop_blur(28.0)
        .min_h(0.0)
        // A press on a greyed model stays here: it would reach the scrim and close the menu.
        .on_press(|_: &mut AppState| {})
        .anchored_fit(anchor, Side::Bottom, Align::End, 8.0)
        .transition(rune::Transition::scale(0.98))
        .child(
            col()
                .key("queue-menu-list")
                .w_full()
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .scroll_edge_fade(12.0)
                .child(col().w_full().gap(2.0).children(rows)),
        );
    Some(
        el().key("queue-menu-layer")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .child(scrim)
            .child(glass_edge(p, panel)),
    )
}

/// The request, preset and accent choice `speak::generate` would make of the item with this model.
fn request(s: &mut AppState, item: &Item, model: &str) -> (Value, String, Accent) {
    let accent = item.accent.unwrap_or_else(|| match item.params["accent"].as_str() {
        Some(accent) => Accent {
            native: accent == "native-us",
            speaker: NativeVoice::from_str(item.params["native_voice"].as_str().unwrap_or_default()),
        },
        None => Accent { native: s.speak.native_accent, speaker: s.speak.native_voice },
    });
    let holos = model == "holos";
    let picks_stress = holos_offered(s, &item.lang) && speak::usable(s, "holos");
    let exact = if picks_stress { holos } else { item.params["exact_stress"] == true };
    let fast = item.params["quality"] == Quality::Fast.as_str();
    let of_item = Choice {
        voice: Some(item.voice_id.clone()),
        languages: HashMap::from([(item.voice_id.clone(), item.lang.clone())]),
        model: if holos { "omnivoice".into() } else { model.to_owned() },
        exact_stress: exact,
        quality: if fast { Quality::Fast } else { Quality::Best },
        accent,
    };
    let own = of_item.swap(s);
    let mut params = item.params.clone();
    params["model"] = json!(speak::model_for(s, &item.lang));
    params["exact_stress"] = json!(speak::exact_stress(s));
    if let Some(params) = params.as_object_mut() {
        params.remove("accent");
        params.remove("native_voice");
        if let Some(speaker) = speak::accent_param(s, &item.lang) {
            params.insert("accent".into(), json!("native-us"));
            params.insert("native_voice".into(), json!(speaker.as_str()));
        }
    }
    let preset = book::preset(s, book::Job::Speak);
    own.swap(s);
    (params, preset, accent)
}

/// What Speak is set to, as far as the model's rules read it.
struct Choice {
    voice: Option<String>,
    languages: HashMap<String, String>,
    model: String,
    exact_stress: bool,
    quality: Quality,
    accent: Accent,
}

impl Choice {
    fn swap(self, s: &mut AppState) -> Choice {
        Choice {
            voice: replace(&mut s.shell.active_voice, self.voice),
            languages: replace(&mut s.speak.languages, self.languages),
            model: replace(&mut s.speak.model, self.model),
            exact_stress: replace(&mut s.speak.exact_stress, self.exact_stress),
            quality: replace(&mut s.speak.quality, self.quality),
            accent: Accent {
                native: replace(&mut s.speak.native_accent, self.accent.native),
                speaker: replace(&mut s.speak.native_voice, self.accent.speaker),
            },
        }
    }
}

fn again(s: &mut AppState, id: u64, model: &str) {
    s.queue.clearing = false;
    let Some(item) = s.queue.get(id).filter(|item| item.status == Status::Done).cloned() else { return };
    if cannot_add(s, &item).is_some() || licence::asks_origin(s, &item.voice_id, licence::Pick::Nothing) {
        return;
    }
    let (params, preset, accent) = request(s, &item, model);
    let Item { text, voice_id, voice, lang, .. } = item;
    super::add(s, New { text, voice_id, voice, lang, preset, params, accent: Some(accent) });
}

fn change(s: &mut AppState, id: u64, model: &str) {
    s.queue.clearing = false;
    let Some(item) = s.queue.get(id).filter(|item| can_change(item)).cloned() else { return };
    if chosen(s, &item) == model || no_voice(s, &item).is_some() {
        return;
    }
    let (params, preset, accent) = request(s, &item, model);
    s.queue.change(id, |i| {
        (i.params, i.preset, i.accent) = (params, preset, Some(accent));
        // A waiting item's reason is about the model it had.
        i.error.take_if(|_| i.status == Status::Waiting);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::TextEdit;

    /// Speak with a voice recorded in Ukrainian, so English has a choice of accent.
    fn app() -> AppState {
        let mut s = AppState::default();
        speak::demo_voice(&mut s, true);
        speak::demo_models(&mut s);
        s.shell.voices.iter_mut().for_each(|v| v.language = "uk".into());
        s.shell.zero_shot_vc = true;
        s.shell.asked = Some(Vec::new());
        s
    }

    fn generated(s: &mut AppState, lang: &str, model: &str) -> u64 {
        s.speak.text = TextEdit::new("Hello there.");
        speak::set_language(s, lang);
        s.speak.exact_stress = model == "holos";
        s.speak.model = if model == "holos" { "omnivoice".into() } else { model.into() };
        speak::generate(s);
        s.queue.items.last().unwrap().id
    }

    fn asks(s: &AppState, id: u64) -> (Value, String, Option<Accent>) {
        let item = s.queue.get(id).unwrap();
        (item.params.clone(), item.preset.clone(), item.accent)
    }

    #[test]
    fn a_changed_model_asks_for_what_generate_would_ask_for() {
        let models =
            [("en", ["auto", "omnivoice", "zonos", "chatterbox"]), ("uk", ["auto", "holos", "zonos", "omnivoice"])];
        for (lang, models) in models {
            for (native, speaker) in
                [(true, NativeVoice::Female), (true, NativeVoice::Auto), (false, NativeVoice::Male)]
            {
                let pairs = models.iter().flat_map(|a| models.iter().map(move |b| (*a, *b)));
                for ((from, to), through) in pairs.flat_map(|pair| [(pair, None), (pair, Some("zonos"))]) {
                    let mut s = app();
                    (s.speak.native_accent, s.speak.native_voice) = (native, speaker);
                    (s.speak.speed, s.speak.quality) = (1.2, Quality::Fast);
                    let wanted = generated(&mut s, lang, to);
                    let id = generated(&mut s, lang, from);
                    s.shell.active_voice = Some("pro".into());
                    (s.speak.native_accent, s.speak.native_voice) = (!native, NativeVoice::Male);
                    (s.speak.speed, s.speak.quality) = (0.9, Quality::Best);
                    s.screen = Screen::Queue;
                    for model in through.into_iter().chain([to]) {
                        change(&mut s, id, model);
                    }
                    assert_eq!(asks(&s, id), asks(&s, wanted), "{lang}: {from} to {to} through {through:?}");
                    let spoken =
                        (&*s.speak.model, s.speak.native_accent, s.speak.quality, s.shell.active_voice.as_deref());
                    let model = if from == "holos" { "omnivoice" } else { from };
                    assert_eq!(spoken, (model, !native, Quality::Best, Some("pro")), "Speak keeps its own");
                }
            }
        }
    }

    #[test]
    fn made_again_it_asks_for_what_generate_would_ask_for_and_goes_to_the_end() {
        for (model, commercial) in [("zonos", false), ("omnivoice", false), ("auto", false), ("omnivoice", true)] {
            let mut s = app();
            crate::ui::licence::demo(&mut s, true, commercial);
            let wanted = generated(&mut s, "en", model);
            let id = generated(&mut s, "en", "omnivoice");
            let last = generated(&mut s, "en", "omnivoice");
            let done = |i: &mut Item| i.status = Status::Done;
            [wanted, id, last].into_iter().for_each(|id| s.queue.change(id, done));
            s.shell.active_voice = Some("pro".into());
            s.queue.cursor = None;
            again(&mut s, id, model);
            let new = s.queue.items.last().unwrap();
            assert_eq!((s.queue.items.len(), new.status), (4, Status::Waiting));
            let (new, made) = (new.id, s.queue.get(id).unwrap());
            assert_eq!(asks(&s, new), asks(&s, wanted), "{model}");
            let of = |i: &Item| (i.text.clone(), i.voice_id.clone(), i.voice.clone(), i.lang.clone());
            assert_eq!(of(s.queue.get(new).unwrap()), of(made));
            assert_eq!(s.queue.cursor, Some(last), "a lone item is the next to play");
        }
    }

    #[test]
    fn a_missing_voice_is_explained_as_speak_would() {
        let mut s = app();
        let id = generated(&mut s, "en", "omnivoice");
        let item = s.queue.get(id).unwrap().clone();
        assert_eq!(no_voice(&s, &item), None);
        s.shell.voices.clear();
        assert_eq!(no_voice(&s, &item), Some(t("queue.voice_gone")));
        s.shell.set_engine(EngineStatus::Starting { since: 0.0 });
        assert_eq!(no_voice(&s, &item), Some(t("speak.wait_engine")));
        speak::scene_engine_stopped(&mut s);
        assert_eq!(no_voice(&s, &item), Some(shell::engine_down(&s, t("speak.engine_not_running"))));
        s.shell.set_engine(EngineStatus::Unavailable { reason: "No client.".into() });
        assert_eq!(no_voice(&s, &item), Some(shell::engine_down(&s, t("speak.engine_not_running"))));
    }

    #[test]
    fn nothing_is_made_again_without_the_voice() {
        let mut s = app();
        let id = generated(&mut s, "en", "omnivoice");
        s.queue.change(id, |i| i.status = Status::Done);
        s.shell.voices.clear();
        again(&mut s, id, "zonos");
        assert_eq!(s.queue.items.len(), 1);
    }

    #[test]
    fn an_item_saved_without_its_accent_choice_takes_the_one_it_asked_for_or_speaks() {
        for asked in [true, false] {
            let mut s = app();
            s.speak.native_voice = NativeVoice::Female;
            let id = generated(&mut s, "en", if asked { "omnivoice" } else { "zonos" });
            assert_eq!(s.queue.get(id).unwrap().params["accent"], if asked { json!("native-us") } else { Value::Null });
            s.queue.change(id, |i| i.accent = None);
            (s.speak.native_accent, s.speak.native_voice) = (!asked, NativeVoice::Male);
            change(&mut s, id, "dots");
            let speaker = if asked { "female" } else { "male" };
            let params = &s.queue.get(id).unwrap().params;
            assert_eq!((&params["accent"], &params["native_voice"]), (&json!("native-us"), &json!(speaker)));
        }
    }

    #[test]
    fn only_the_request_of_an_item_that_is_not_made_changes() {
        for status in [Status::Waiting, Status::Failed, Status::Stopped, Status::Running, Status::Done] {
            let mut s = app();
            let id = generated(&mut s, "en", "omnivoice");
            s.queue.change(id, |i| (i.status, i.starts, i.error) = (status, 2, Some("no".into())));
            s.queue.load(s.queue.file());
            let was = s.queue.get(id).unwrap().clone();
            change(&mut s, id, "zonos");
            let item = s.queue.get(id).unwrap().clone();
            let changes = matches!(status, Status::Waiting | Status::Failed | Status::Stopped);
            assert_eq!((item.params["model"] == "zonos", s.queue.dirty), (changes, changes), "{status:?}");
            assert_eq!(serde_json::from_value::<Item>(json!(item)).unwrap(), item);
            let error = if status == Status::Waiting { None } else { was.error.clone() };
            assert_eq!(item.error, error, "{status:?}");
            let back =
                Item { params: was.params.clone(), preset: was.preset.clone(), error: was.error.clone(), ..item };
            assert_eq!(back, was);
        }
    }
}
