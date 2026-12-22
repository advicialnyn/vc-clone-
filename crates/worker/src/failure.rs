use mimvox_licence::cloud::End;
use mimvox_worker::recipe::Failure;

pub const SPLIT_CHARACTER_VOICES: &str = "Character voices are made by one worker only.";

pub fn failure(code: &str) -> Failure {
    Failure { code: code.into(), message: sentence(code).into(), reason: None }
}

/// The failure as the server and the log may have it: the engine's own sentence can hold a voice's name.
pub fn failed(failure: Failure) -> End {
    let sentence =
        if failure.message == SPLIT_CHARACTER_VOICES { SPLIT_CHARACTER_VOICES } else { sentence(&failure.code) };
    let message = match failure.reason.filter(|reason| is_word(reason)) {
        Some(reason) => format!("{sentence} ({reason})"),
        None => sentence.into(),
    };
    let code = if is_word(&failure.code) { failure.code } else { "internal".into() };
    End::Failed { code, message }
}

fn sentence(code: &str) -> &'static str {
    match code {
        "bad_request" => "The job cannot be made as it was asked for.",
        "busy" => "The voice engine was busy.",
        "cancelled" => "The voice engine cancelled the job.",
        "internal" => "The voice engine or the worker failed.",
        "mismatch" => "The job is not the one that was paid for.",
        "missing_input" => "A file of the job is missing.",
        "no_memory" => "The graphics card ran out of memory.",
        "not_found" => "The voice engine did not find something the job needs.",
        "not_ready" => "The voice engine was not ready for the job.",
        "report" => "A finished file could not be reported.",
        "timeout" => "The part did not finish in time.",
        "too_large" => "A finished file is too large to be sent.",
        "upload" => "A finished file could not be sent.",
        _ => "The part could not be made.",
    }
}

fn is_word(text: &str) -> bool {
    (1..=40).contains(&text.len()) && text.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}
