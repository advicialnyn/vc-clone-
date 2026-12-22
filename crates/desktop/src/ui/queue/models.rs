use super::Item;
use crate::state::AppState;
use crate::ui::{setuprun, speak};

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
