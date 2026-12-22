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
    if part.positions.len() != part.recipe.chapters.len() {
        params["m4b"] = false.into();
    }
    let m4b = params["m4b"] == true;
    params["chapters"] = chapters
        .iter()
        .map(|&(at, _)| numbered(&params["chapters"], at))
        .collect::<Option<Value>>()
        .ok_or_else(Failure::mismatch)?;

    let (job, answer) = start_job(engine, "book.start", &params, limits)?;
    // The engine leaves out a chapter without words, and its `index` counts only those it reads.
    if answer["chapters"] != chapters.len() {
        return Err(Failure::new("bad_request", "A chapter of the book has no words to read."));
    }
    let mut last = None;
    loop {
        let (event, data) = job_event(engine, &job)?;
        match event.as_str() {
            "book.progress" => sink.progress(read::<BookProgress>(data)?.totals.percent / 100.0),
            "book.chapter" => {
                let done: BookChapterDone = read(data)?;
                let &(at, index) = chapters.get(done.index as usize).ok_or_else(Failure::unreadable)?;
                let file = made(done.path, &format!("out-{at:04}"), index)?;
                if m4b && done.index as usize + 1 == chapters.len() {
                    last = Some(file);
                } else {
                    hand_over(sink, file)?;
                }
            }
            "book.done" => {
                let done: BookDone = read(data)?;
                let ran = Ran { work_s: started.elapsed().as_secs_f32(), audio_s: done.totals.audio_s };
                let whole = done.m4b.map(|path| made(path, "book", None)).transpose()?;
                for file in whole.into_iter().chain(last) {
                    hand_over(sink, file)?;
                }
                return Ok(ran);
            }
            "book.paused" => return Err(Failure::new("internal", "The voice engine paused the book.")),
            _ => {}
        }
    }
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
    let number = fields.entry("number").or_insert(Value::Null);
    if number.is_null() {
        *number = (at + 1).into();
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
