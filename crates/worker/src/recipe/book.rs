use std::path::PathBuf;
use std::time::Instant;

use mimvox_engine_client::protocol::{BookChapterDone, BookDone, BookProgress};
use serde_json::Value;

use super::{Failure, Limits, MadeFile, Part, Ran, Sink, extension, hand_over, job_event, read, start_job};
use crate::engine::Engine;

pub(super) fn book(
    engine: &Engine,
    part: &Part,
    mut params: Value,
    sink: &mut dyn Sink,
    limits: Limits,
    started: Instant,
) -> Result<Ran, Failure> {
    let chapters = chapters(part)?;
    if !part.is_whole_book() {
        params["m4b"] = false.into();
    }
    let m4b = params["m4b"] == true;
    // With the app's own name for the book the engine goes on with one it has. The source is a path on the user's
    // computer.
    params.as_object_mut().map(|params| ["ref", "source"].map(|name| params.remove(name)));
    let asked: Vec<Value> = chapters
        .iter()
        .map(|&(at, _)| numbered(&params["chapters"], at))
        .collect::<Option<_>>()
        .ok_or_else(Failure::mismatch)?;
    if asked.iter().enumerate().any(|(i, chapter)| asked[..i].iter().any(|c| c["number"] == chapter["number"])) {
        return Err(Failure::new("bad_request", "Two chapters of the book have the same number."));
    }
    params["chapters"] = asked.into();

    let (job, answer, accepted) = start_job(engine, "book.start", &params, limits)?;
    // The engine leaves out a chapter without words, and its `index` counts only those it reads.
    if answer["chapters"] != chapters.len() {
        return Err(Failure::new("bad_request", "A chapter of the book has no words to read."));
    }
    let mut arrived = 0;
    let mut last = None;
    loop {
        let (event, data) = job_event(engine, &job)?;
        match event.as_str() {
            "book.progress" => sink.progress(read::<BookProgress>(data)?.totals.percent / 100.0),
            "book.chapter" => {
                let done: BookChapterDone = read(data)?;
                let &(at, index) =
                    chapters.get(arrived).filter(|_| done.index as usize == arrived).ok_or_else(lost_chapter)?;
                arrived += 1;
                let file = made(done.path, &format!("out-{at:04}"), index)?;
                if m4b && arrived == chapters.len() {
                    last = Some(file);
                } else {
                    hand_over(sink, limits, vec![file])?;
                }
            }
            "book.done" => {
                let done: BookDone = read(data)?;
                if arrived != chapters.len() {
                    return Err(lost_chapter());
                }
                if m4b && done.m4b.is_none() {
                    return Err(Failure::new("internal", "The audiobook file could not be made."));
                }
                let ran = Ran {
                    load_s: (accepted - started).as_secs_f32(),
                    work_s: accepted.elapsed().as_secs_f32(),
                    audio_s: done.totals.audio_s,
                };
                let whole = done.m4b.map(|path| made(path, "book", None)).transpose()?;
                hand_over(sink, limits, whole.into_iter().chain(last).collect())?;
                return Ok(ran);
            }
            "book.paused" => return Err(Failure::new("internal", "The voice engine paused the book.")),
            _ => {}
        }
    }
}

fn lost_chapter() -> Failure {
    Failure::new("internal", "The voice engine left out a chapter of the book.")
}

/// The chapters to read, as positions in the recipe's `params.chapters`; the last one of a position of the part comes
/// with that position.
fn chapters(part: &Part) -> Result<Vec<(u32, Option<u32>)>, Failure> {
    let mut positions = part.positions.to_vec();
    positions.sort_unstable();
    let mut chapters = Vec::new();
    for position in positions {
        let (last, before) =
            part.recipe.chapters.get(position as usize).and_then(|c| c.split_last()).ok_or_else(Failure::mismatch)?;
        chapters.extend(before.iter().map(|&at| (at, None)));
        chapters.push((*last, Some(position)));
    }
    Ok(chapters)
}

fn numbered(chapters: &Value, at: u32) -> Option<Value> {
    let mut chapter = chapters.get(at as usize)?.clone();
    let fields = chapter.as_object_mut()?;
    if fields.get("number").and_then(Value::as_u64).is_none_or(|number| number == 0) {
        fields.insert("number".into(), (at + 1).into());
    }
    // The engine's `_clean_chapters` names an untitled chapter by its place in the request, which here is only a part
    // of the book.
    let title = fields.entry("title").or_insert("".into());
    if title.as_str().is_some_and(|title| title.trim().is_empty()) {
        *title = format!("Chapter {}", at + 1).into();
    }
    Some(chapter)
}

fn made(path: PathBuf, name: &str, index: Option<u32>) -> Result<MadeFile, Failure> {
    Ok(MadeFile { name: format!("{name}.{}", extension(&path)?), index, path })
}
