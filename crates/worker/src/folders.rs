use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Context;
use mimvox_engine_client::path::FullPath;

use crate::log;

fn work_dir() -> anyhow::Result<FullPath> {
    let dir = std::env::var_os("MIMVOX_WORK_DIR").filter(|dir| !dir.is_empty()).unwrap_or("/work".into());
    FullPath::full(PathBuf::from(dir)).context("MIMVOX_WORK_DIR")
}

/// Where the engine copies a voice's index: its own choice is beside Applio, on the volume all workers share.
pub fn index_dir() -> anyhow::Result<FullPath> {
    Ok(work_dir()?.join("data/index"))
}

/// Where a training keeps the cut recordings and its checkpoints, which must not stay on the volume all workers share.
pub fn train_dir() -> anyhow::Result<FullPath> {
    Ok(work_dir()?.join("data/train"))
}

/// The engine's data folder and the inputs' folder, both empty.
pub fn empty() -> anyhow::Result<(FullPath, FullPath)> {
    let dir = work_dir()?;
    let empty = |folder: FullPath| {
        match folder.remove_dir_all() {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => folder.create_dir_all(),
        }
        .context("cannot empty a work folder")?;
        anyhow::Ok(folder)
    };
    let (data, inputs) = (empty(dir.join("data")), empty(dir.join("in")));
    Ok((data?, inputs?))
}

/// Tries until an ended engine has let go of its files, for at most this long; whether they are empty.
pub fn clear(within: Duration) -> bool {
    let (tell, cleared) = mpsc::channel();
    std::thread::spawn(move || {
        while empty().is_err() {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = tell.send(());
    });
    let emptied = cleared.recv_timeout(within).is_ok();
    if !emptied {
        log(format_args!("the work folders were not emptied"));
    }
    emptied
}
