//! Runs mimvox-server receive with the engine of the receivers' tests, and a host that has its line.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use mimvox_engine_client::path::FullPath;
use mimvox_receivers::address::{self, Address};
use mimvox_receivers::channel::{self, Folder, Incoming};
use mimvox_receivers::wire::{FileRef, Hello, Message};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader, Lines};
use tokio::net::TcpStream;
use tokio::process::{Child, ChildStderr, ChildStdout, Command};

const WAIT: Duration = Duration::from_secs(20);

fn python() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .flat_map(|d| ["python3", "python", "python.exe"].map(|n| d.join(n)))
        .filter(|p| p.is_file())
        .find(|p| std::process::Command::new(p).arg("--version").output().is_ok_and(|o| o.status.success()))
        .expect("python3 on PATH")
}

struct Home(tempfile::TempDir);

struct Running {
    child: Child,
    stdout: BufReader<ChildStdout>,
    stderr: Lines<BufReader<ChildStderr>>,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("data")).unwrap();
        let python = python().display().to_string().replace('\\', "/");
        std::fs::write(dir.path().join("runtime.toml"), format!("[python]\nengine = \"{python}\"\n")).unwrap();
        Self(dir)
    }

    fn command(&self, args: &[&str]) -> Command {
        let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("../receivers/tests/fake_engine_src");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mimvox-server"));
        cmd.args(["receive", "--name", "attic", "--data-dir"])
            .arg(self.0.path().join("data"))
            .args(args)
            .env("HOME", self.0.path().join("home"))
            .env("XDG_CONFIG_HOME", self.0.path().join("home/config"))
            .env("MIMVOX_RUNTIME", self.0.path().join("runtime.toml"))
            .env("MIMVOX_ENGINE_SRC", engine.canonicalize().map(|p| dunce(&p)).unwrap())
            .env_remove("MIMVOX_DATA")
            .env_remove("MIMVOX_COMPONENTS")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd
    }

    fn start(&self, mut cmd: Command) -> Running {
        let mut child = cmd.spawn().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let stderr = BufReader::new(child.stderr.take().unwrap()).lines();
        Running { child, stdout, stderr }
    }
}

/// Without the `\\?\` that Windows' own canonical form has.
fn dunce(path: &Path) -> PathBuf {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\").map_or_else(|| path.to_path_buf(), PathBuf::from)
}

impl Running {
    async fn line(&mut self) -> String {
        let mut line = String::new();
        tokio::time::timeout(WAIT, self.stdout.read_line(&mut line)).await.expect("no line").unwrap();
        line.trim_end().to_owned()
    }

    async fn says(&mut self, needle: &str, never: &str) {
        let said = async {
            while let Some(line) = self.stderr.next_line().await.unwrap() {
                assert!(!line.contains(never), "{line}");
                if line.contains(needle) {
                    return;
                }
            }
            panic!("it ended before {needle:?}");
        };
        tokio::time::timeout(WAIT, said).await.unwrap_or_else(|_| panic!("no {needle:?}"));
    }

    /// Ends it; what else it wrote to stdout.
    async fn end(mut self) -> String {
        #[cfg(unix)]
        {
            let pid = self.child.id().unwrap().to_string();
            assert!(std::process::Command::new("kill").arg(pid).status().unwrap().success());
            let status = tokio::time::timeout(WAIT, self.child.wait()).await.expect("goes on").unwrap();
            assert!(status.success(), "{status}");
        }
        #[cfg(not(unix))]
        self.child.kill().await.unwrap();
        let mut rest = String::new();
        self.stdout.read_to_string(&mut rest).await.unwrap();
        rest
    }
}

#[tokio::test]
async fn a_host_with_the_line_gets_its_block() {
    let home = Home::new();
    let mut server = home.start(home.command(&["--port", "0"]));
    let line = server.line().await;
    let Address::Net { port, code, .. } = address::parse(&line).unwrap() else { panic!("{line}") };

    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let path = FullPath::full(home.0.path()).unwrap();
    let folder = Folder { path: path.clone(), private: true, max_file: 1 << 20 };
    let (tx, mut rx) = channel::connect(stream, &code, folder).await.unwrap();
    let (app, name, system) = ("test".into(), "desk".into(), "linux".into());
    tx.send(&Message::Hello(Hello { protocol: 1, app, name, system, ..Hello::default() })).await.unwrap();
    let Incoming::Message(Message::Hello(hello)) = rx.recv().await.unwrap() else { panic!("no hello") };
    assert_eq!(hello.name, "attic");
    server.says("desk is connected", &code.grouped()).await;
    if hello.state.is_none_or(|s| s.models.is_empty()) {
        let Incoming::Message(Message::State(state)) = rx.recv().await.unwrap() else { panic!("no state") };
        assert_eq!(state.models.len(), 1);
    }

    std::fs::write(home.0.path().join("clip.wav"), "clip ").unwrap();
    let clip = channel::hashed(&path.join("clip.wav")).await.unwrap();
    let (role, name) = ("reference".into(), "reference.wav".into());
    let files = vec![FileRef { role, name, sha256: clip.sha256.clone(), size: clip.size }];
    let params = json!({ "backend": "chatterbox", "text": "one", "lang": "en", "params": {} });
    tx.send(&Message::Run { id: 1, op: "synth".into(), params, files }).await.unwrap();
    tx.send_file(clip).await.unwrap();
    let made = loop {
        match rx.recv().await.unwrap() {
            Incoming::File(made) => break made,
            Incoming::Message(Message::Need { .. }) => {}
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(std::fs::read(made.file.path()).unwrap(), b"clip one");
    drop((tx, rx));
    server.says("desk has left", &code.grouped()).await;
    assert_eq!(server.end().await, "", "only one line");

    let mut again = home.start(home.command(&["--port", "0"]));
    let Address::Net { code: same, .. } = address::parse(&again.line().await).unwrap() else { panic!() };
    assert!(same == code);
    again.end().await;
    let mut fresh = home.start(home.command(&["--port", "0", "--new-code"]));
    let Address::Net { code: new, .. } = address::parse(&fresh.line().await).unwrap() else { panic!() };
    assert!(new != code);
    fresh.end().await;
}

#[tokio::test]
async fn in_the_image_the_address_is_left_to_the_user() {
    let home = Home::new();
    let mut cmd = home.command(&["--port", "0"]);
    cmd.env("MIMVOX_COMPONENTS", "omnivoice");
    let mut server = home.start(cmd);
    let line = server.line().await;
    assert!(line.starts_with("mimvox://ADDRESS:"), "{line}");
    server.says("in place of ADDRESS", "mimvox://").await;
    server.end().await;
}

#[tokio::test]
async fn a_taken_port_ends_it_with_what_to_do() {
    let home = Home::new();
    let taken = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    let out = tokio::time::timeout(WAIT, home.command(&["--port", &port]).output()).await.unwrap().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && out.stdout.is_empty());
    assert!(said.contains("in use by another program; choose another with --port"), "{said}");
}
