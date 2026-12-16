//! Runs mimvox-server with a licence in a home folder of its own, against tests/fake_engine_src.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

struct Home {
    dir: tempfile::TempDir,
    server: String,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("data")).unwrap();
        Home { dir, server: "http://127.0.0.1:1".into() }
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mimvox-server"));
        cmd.arg("--data-dir")
            .arg(self.data())
            .args(args)
            .env("HOME", self.dir.path().join("home"))
            .env("XDG_CONFIG_HOME", self.dir.path().join("home/config"))
            .env("MIMVOX_LICENCE_SERVER", &self.server)
            .env("MIMVOX_RUNTIME", self.dir.path().join("runtime.toml"))
            .env("MIMVOX_ENGINE_SRC", Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_engine_src"))
            .env_remove("MIMVOX_API_TOKEN")
            .env_remove("MIMVOX_DATA")
            .stdin(Stdio::null());
        cmd
    }

    fn run(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let Output { status, stdout, stderr } = self.command(args).output().unwrap();
        (status.code(), String::from_utf8(stdout).unwrap(), String::from_utf8(stderr).unwrap())
    }
}

#[test]
fn a_build_without_a_key_has_no_commercial_mode() {
    if mimvox_licence::available() {
        return;
    }
    let home = Home::new();
    let none = "This build of mimvox-server has no commercial mode.";
    let (code, out, err) = home.run(&["licence", "status"]);
    assert_eq!((code, out.as_str()), (Some(0), "personal\n"));
    assert!(err.contains(none), "{err}");
    for args in [&["load", "x.json"][..], &["use", "commercial"], &["use", "personal"], &["remove"]] {
        let (code, out, err) = home.run(&[&["licence"], args].concat());
        assert_eq!((code, out.as_str()), (Some(1), ""), "{args:?}");
        assert!(err.contains(none), "{err}");
    }
    assert_eq!(std::fs::read_dir(home.data()).unwrap().count(), 0);
    assert!(!home.dir.path().join("home").exists());
}

#[cfg(all(unix, feature = "licence-dev"))]
mod with_a_key {
    use super::*;
    use axum::Json;
    use axum::extract::State as Shared;
    use axum::routing::post;
    use mimvox_licence::{Licence, Receipt, State, dev_signing_key, seal};
    use serde_json::Value;
    use std::io::{BufRead, BufReader, Lines};
    use std::process::{Child, ChildStderr};
    use std::sync::{Arc, Mutex};

    type Active = Arc<Mutex<Option<String>>>;

    async fn check(Shared(active): Shared<Active>, Json(asked): Json<Value>) -> String {
        let device = asked["device"].as_str().unwrap().to_owned();
        let mut active = active.lock().unwrap();
        if active.is_none() || asked["take"] == true {
            *active = Some(device.clone());
        }
        let state = if active.as_ref() == Some(&device) { State::Active } else { State::Moved };
        seal(&Receipt { v: 1, licence: "id-7".into(), device, state, at: "now".into() }, &dev_signing_key())
    }

    async fn online(home: &mut Home) -> Active {
        let active = Active::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        home.server = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().route("/v1/check", post(check)).with_state(active.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        active
    }

    fn licence_file(home: &Home) -> String {
        let licence =
            Licence { v: 1, id: "id-7".into(), number: 7, name: "Ada Lovelace".into(), issued: "2026-12-16".into() };
        let path = home.dir.path().join("file.json");
        std::fs::write(&path, seal(&licence, &dev_signing_key())).unwrap();
        path.display().to_string()
    }

    struct Service {
        child: Child,
        lines: Lines<BufReader<ChildStderr>>,
        seen: String,
    }

    impl Service {
        fn start(home: &Home) -> Self {
            let python = Command::new("python3").args(["-c", "import sys; print(sys.executable)"]).output().unwrap();
            let python = String::from_utf8(python.stdout).unwrap();
            let runtime = format!("[python]\nengine = \"{}\"\n", python.trim());
            std::fs::write(home.dir.path().join("runtime.toml"), runtime).unwrap();
            let mut child = home.command(&["--bind", "127.0.0.1:0"]).stderr(Stdio::piped()).spawn().unwrap();
            let lines = BufReader::new(child.stderr.take().unwrap()).lines();
            Service { child, lines, seen: String::new() }
        }

        fn until(&mut self, needles: &[&str]) {
            while !needles.iter().all(|n| self.seen.contains(n)) {
                let line = self.lines.next().unwrap_or_else(|| panic!("no {needles:?} in {}", self.seen)).unwrap();
                self.seen += &(line + "\n");
            }
        }

        fn stop(mut self) -> Option<i32> {
            Command::new("kill").arg(self.child.id().to_string()).status().unwrap();
            self.child.wait().unwrap().code()
        }
    }

    impl Drop for Service {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_licence_is_loaded_used_and_moved_away() {
        let mut home = Home::new();
        let file = licence_file(&home);
        assert_eq!(home.run(&["licence", "status"]), (Some(0), "personal\n".into(), String::new()));
        let (code, _, err) = home.run(&["licence", "load", home.dir.path().join("none.json").to_str().unwrap()]);
        assert_eq!(code, Some(1));
        assert!(err.contains("cannot be opened"), "{err}");
        let (code, out, err) = home.run(&["licence", "load", &file]);
        assert_eq!((code, out.as_str()), (Some(1), ""));
        assert!(err.contains("--move") && err.contains("one computer at a time"), "{err}");
        let (code, _, err) = home.run(&["licence", "load", &file, "--move"]);
        assert_eq!(code, Some(1), "offline");
        assert!(err.contains("needs the internet"), "{err}");

        let active = online(&mut home).await;
        assert_eq!(home.run(&["licence", "load", &file, "--move"]).0, Some(0));
        let (code, out, _) = home.run(&["licence", "use", "commercial"]);
        assert_eq!(code, Some(0));
        assert!(out.contains("MVX-0000007") && out.contains("next start"), "{out}");
        assert!(home.run(&["licence", "status"]).1.starts_with("commercial\n"));

        *active.lock().unwrap() = Some("another".into());
        let mut service = Service::start(&home);
        service.until(&["Commercial mode, licence MVX-0000007", "engine fake ready", "next start is in Personal mode"]);
        assert_eq!(service.stop(), Some(0));
        let mut service = Service::start(&home);
        service.until(&["Personal mode: licence MVX-0000007 is now used on another computer", "engine fake ready"]);
        assert_eq!(service.stop(), Some(0));
        let modes: Vec<String> = std::fs::read_to_string(home.data().join("started"))
            .unwrap()
            .lines()
            .map(|l| l.split(' ').nth(1).unwrap().to_owned())
            .collect();
        assert_eq!(modes, ["7", "None"]);
        assert_eq!(home.run(&["licence", "remove"]).0, Some(0));
        assert_eq!(home.run(&["licence", "status"]).1, "personal\n");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_service_is_down_rather_than_personal() {
        let mut home = Home::new();
        let file = licence_file(&home);
        let _active = online(&mut home).await;
        assert_eq!(home.run(&["licence", "load", &file, "--move"]).0, Some(0));
        assert_eq!(home.run(&["licence", "use", "commercial"]).0, Some(0));
        for (says, why) in
            [("personal", "the engine runs in Personal mode"), ("refuses", "does not start in Commercial")]
        {
            std::fs::write(home.data().join("says"), says).unwrap();
            let mut service = Service::start(&home);
            service.until(&[why]);
            assert_eq!(service.child.wait().unwrap().code(), Some(1));
        }

        std::fs::write(home.data().join("says"), "silent").unwrap();
        let mut service = Service::start(&home);
        service.until(&["listening on", "is confirmed"]);
        let since = std::time::Instant::now();
        while std::fs::read_to_string(home.data().join("started")).unwrap().lines().count() < 2 {
            assert!(since.elapsed().as_secs() < 20);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(service.stop(), Some(0), "it stops while the engine still starts");
        for line in std::fs::read_to_string(home.data().join("started")).unwrap().lines() {
            let pid = line.split(' ').next().unwrap();
            assert!(!Command::new("kill").args(["-0", pid]).stderr(Stdio::null()).status().unwrap().success(), "{pid}");
        }
    }
}
