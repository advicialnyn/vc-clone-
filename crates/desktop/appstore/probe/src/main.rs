//! A sandboxed stand-in for the app: starts bundled programs (`@` in an argument means inside Resources), opens file
//! panels, records.
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

fn said<T, E: std::fmt::Display>(what: &str, result: Result<T, E>) {
    match result {
        Ok(_) => println!("{what}: yes"),
        Err(e) => println!("{what}: no ({e})"),
    }
}

fn child_reads(path: &Path) {
    let status = Command::new("/bin/cat").arg(path).stdout(std::process::Stdio::null()).output();
    match status {
        Ok(out) if out.status.success() => println!("child reads it: yes"),
        Ok(out) => println!("child reads it: no ({})", String::from_utf8_lossy(&out.stderr).trim()),
        Err(e) => println!("child reads it: no ({e})"),
    }
}

fn panels() {
    if let Some(file) = rfd::FileDialog::new().set_title("Probe: open any file").pick_file() {
        said("app reads the opened file", std::fs::read(&file));
        child_reads(&file);
    }
    if let Some(file) = rfd::FileDialog::new().set_title("Probe: save").set_file_name("probe-saved.txt").save_file() {
        let part = PathBuf::from(format!("{}.part", file.display()));
        said("write beside the saved file", std::fs::write(&part, "x"));
        said("write the saved file", std::fs::write(&file, "x"));
    }
}

fn record() {
    let device = cpal::default_host().default_input_device().expect("a microphone");
    let config = device.default_input_config().expect("its format");
    let peak = Arc::new(Mutex::new(0f32));
    let seen = peak.clone();
    let stream = device
        .build_input_stream(
            &config.config(),
            move |data: &[f32], _: &_| {
                let mut peak = seen.lock().unwrap();
                *peak = data.iter().fold(*peak, |p, x| p.max(x.abs()));
            },
            |e| println!("microphone: {e}"),
            None,
        )
        .expect("a stream");
    stream.play().expect("recording");
    std::thread::sleep(Duration::from_secs(20));
    println!("microphone peak: {}", peak.lock().unwrap());
}

fn main() -> ExitCode {
    let exe = std::env::current_exe().expect("own path");
    let resources = exe.parent().and_then(Path::parent).expect("a bundle").join("Resources");
    let mut args = std::env::args_os().skip(1);
    match args.next().as_deref().and_then(|a| a.to_str()) {
        Some("panels") => panels(),
        Some("record") => record(),
        Some("run") => {
            let program = resources.join(args.next().expect("a program inside Resources"));
            let status = Command::new(&program)
                .args(args.map(|a| match a.to_str().and_then(|a| a.strip_prefix('@')) {
                    Some(inside) => resources.join(inside).into_os_string(),
                    None => a,
                }))
                .env("PROBE_RESOURCES", &resources)
                .env("PYTHONDONTWRITEBYTECODE", "1")
                .status();
            println!("exit: {status:?}");
            return if status.is_ok_and(|s| s.success()) { ExitCode::SUCCESS } else { ExitCode::FAILURE };
        }
        other => println!("probe: run, panels or record, not {other:?}"),
    }
    ExitCode::SUCCESS
}
