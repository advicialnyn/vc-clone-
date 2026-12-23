use super::theme::Palette;
use crate::state::AppState;
use rune::{Cx, El, Tx, el};

pub fn on(_: &AppState) -> bool {
    false
}

pub fn code_is_enough(_: &AppState) -> bool {
    false
}

pub fn demo_code(_: &mut AppState) {}

pub fn needs(_: &str) -> bool {
    true
}

pub fn working(_: &AppState) -> bool {
    false
}

pub fn restore(_: &mut AppState) {}

pub fn on_focus(_: &mut AppState) {}

pub fn settle(_: &mut AppState, _: &mut Tx) -> bool {
    false
}

pub fn stop_on_exit() {}

pub fn settings_row(_: &AppState, _: Palette) -> Option<El> {
    None
}

pub fn setup_choice(_: &AppState, _: Palette) -> Option<El> {
    None
}

pub fn view(_: &AppState, _: &mut Cx<AppState>) -> El {
    el()
}

pub fn scenes() -> &'static [super::Scene] {
    &[]
}
