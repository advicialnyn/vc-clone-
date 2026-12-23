//! Whether the firewall of this computer lets others reach a port of this program. Read only, but for [`allow`].

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Firewall {
    Open,
    /// Nothing certain: the host finds out when it gets no answer.
    Unknown,
    /// Windows, in a private network: [`allow`] lets the others in.
    Windows,
    /// Windows, in a network that is set to public.
    WindowsPublic,
    Mac,
    /// One is on, and nothing says that the port is open: its rules are for the administrator only.
    Linux,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Allowed {
    Done,
    /// The user said no to the question of Windows.
    Refused,
    Failed,
}

/// May take some seconds.
pub fn look(port: u16) -> Firewall {
    system::look(port)
}

/// Adds the one rule for this program and port in private networks. Windows asks for an administrator first.
pub fn allow(port: u16) -> Allowed {
    system::allow(port)
}

/// Opens the system's settings where what [`look`] found is changed.
pub fn open_settings(found: Firewall) -> std::io::Result<()> {
    let (program, page) = match found {
        Firewall::Windows | Firewall::WindowsPublic => ("explorer.exe", "ms-settings:network-status"),
        Firewall::Mac => ("/usr/bin/open", "x-apple.systempreferences:com.apple.Network-Settings.extension?Firewall"),
        _ => return Err(std::io::ErrorKind::Unsupported.into()),
    };
    // `explorer.exe` ends with 1 when it has opened the page too.
    std::process::Command::new(program).arg(page).status().map(drop)
}

/// The rules of Windows as far as they say who reaches this program.
#[cfg(any(windows, test))]
mod rules {
    use super::Firewall;

    pub const PRIVATE: i32 = 2;
    pub const PUBLIC: i32 = 4;

    pub struct Rule {
        pub name: String,
        pub allows: bool,
        /// Empty for every program.
        pub program: String,
        /// Empty for every port.
        pub ports: String,
        pub profiles: i32,
    }

    /// A kind of network the computer is in now.
    pub struct Profile {
        pub kind: i32,
        pub on: bool,
        /// What no rule names gets in.
        pub lets_in: bool,
        /// No rule helps.
        pub shut: bool,
    }

    impl Rule {
        fn is_for(&self, kind: i32, program: &str, port: u16) -> bool {
            self.profiles & kind != 0
                && (self.program.is_empty() || self.program.to_lowercase() == program.to_lowercase())
                && has(&self.ports, port)
        }
    }

    fn has(ports: &str, port: u16) -> bool {
        ports.is_empty()
            || ports.split(',').map(str::trim).any(|part| match part.split_once('-') {
                Some((first, last)) => {
                    matches!((first.parse(), last.parse()), (Ok(a), Ok(b)) if (a..=b).contains(&port))
                }
                None => part == "*" || part.parse() == Ok(port),
            })
    }

    pub fn judge(now: &[Profile], rules: &[Rule], program: &str, port: u16) -> Firewall {
        let opens = |p: &Profile| {
            let mut own = rules.iter().filter(|r| r.is_for(p.kind, program, port)).peekable();
            let named = own.peek().is_some();
            !p.on || !p.shut && own.all(|r| r.allows) && (named || p.lets_in)
        };
        let is = |kind| now.iter().any(|p| p.kind == kind && !p.shut);
        if now.iter().any(opens) {
            Firewall::Open
        } else if is(PRIVATE) {
            Firewall::Windows
        } else if is(PUBLIC) {
            Firewall::WindowsPublic
        } else {
            Firewall::Unknown
        }
    }

    /// What `netsh` is told. A rule that blocks the program, as the question of Windows leaves behind when it is
    /// cancelled, wins over every other: it is turned into the one that allows.
    pub fn command(rules: &[Rule], program: &str, port: u16) -> String {
        let blocks = rules
            .iter()
            .find(|r| !r.allows && !r.program.is_empty() && r.is_for(PRIVATE, program, port) && !r.name.contains('"'));
        let how = format!("action=allow protocol=TCP localport={port} profile=private");
        match blocks {
            Some(Rule { name, .. }) => format!(
                "advfirewall firewall set rule name=\"{name}\" dir=in program=\"{program}\" protocol=TCP new {how}"
            ),
            None => format!("advfirewall firewall add rule name=\"Mimvox\" dir=in program=\"{program}\" {how}"),
        }
    }
}

#[cfg(windows)]
mod system {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null;

    use windows::Win32::NetworkManagement::WindowsFirewall::{
        INetFwPolicy2, INetFwRule3, NET_FW_ACTION_ALLOW, NET_FW_PROFILE_TYPE2, NET_FW_RULE_DIR_IN, NetFwPolicy2,
    };
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
    use windows::Win32::System::Ole::IEnumVARIANT;
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::{Interface, Result};
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    use super::rules::{Profile, Rule, command, judge};
    use super::{Allowed, Firewall};

    const TCP: i32 = 6;
    const EVERY_PROTOCOL: i32 = 256;

    fn program() -> Option<String> {
        let exe = std::env::current_exe().ok()?.into_os_string().into_string().ok()?;
        Some(exe.strip_prefix(r"\\?\").map_or(exe.clone(), str::to_owned))
    }

    pub fn look(port: u16) -> Firewall {
        let Some(program) = program() else { return Firewall::Unknown };
        match read() {
            Ok((now, rules)) => judge(&now, &rules, &program, port),
            Err(e) => {
                eprintln!("mimvox: cannot read the rules of the firewall: {e}");
                Firewall::Unknown
            }
        }
    }

    pub fn read() -> Result<(Vec<Profile>, Vec<Rule>)> {
        // SAFETY: calls of the COM interfaces as they are declared; a thread that has COM already keeps it.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let policy: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)?;
            let kinds = policy.CurrentProfileTypes()?;
            let mut now = Vec::new();
            for kind in [1, 2, 4].into_iter().filter(|kind| kinds & kind != 0) {
                let of = NET_FW_PROFILE_TYPE2(kind);
                now.push(Profile {
                    kind,
                    on: policy.get_FirewallEnabled(of)?.as_bool(),
                    lets_in: policy.get_DefaultInboundAction(of)? == NET_FW_ACTION_ALLOW,
                    shut: policy.get_BlockAllInboundTraffic(of)?.as_bool(),
                });
            }
            let all: IEnumVARIANT = policy.Rules()?._NewEnum()?.cast()?;
            let mut rules = Vec::new();
            loop {
                let (mut next, mut got) = ([VARIANT::default()], 0);
                if all.Next(&mut next, &mut got).is_err() || got == 0 {
                    break;
                }
                let rule = windows::Win32::System::Com::IDispatch::try_from(&next[0])?.cast::<INetFwRule3>();
                if let Ok(Some(rule)) = rule.and_then(|r| relevant(&r)) {
                    rules.push(rule);
                }
            }
            Ok((now, rules))
        }
    }

    unsafe fn relevant(rule: &INetFwRule3) -> Result<Option<Rule>> {
        unsafe {
            let protocol = rule.Protocol()?;
            if !rule.Enabled()?.as_bool()
                || rule.Direction()? != NET_FW_RULE_DIR_IN
                || ![TCP, EVERY_PROTOCOL].contains(&protocol)
                || !rule.ServiceName()?.is_empty()
                || !rule.LocalAppPackageId()?.is_empty()
            {
                return Ok(None);
            }
            // The rule of an app from the Store names no program and often no package, only the user who has the app.
            let program = rule.ApplicationName()?.to_string();
            if program.is_empty() && !rule.LocalUserOwner()?.is_empty() {
                return Ok(None);
            }
            let allows = rule.Action()? == NET_FW_ACTION_ALLOW;
            let some_only = !["", "*"].contains(&rule.RemoteAddresses()?.to_string().as_str());
            if allows && rule.SecureFlags()? != 0 || !allows && some_only {
                return Ok(None);
            }
            Ok(Some(Rule {
                name: rule.Name()?.to_string(),
                allows,
                program,
                ports: rule.LocalPorts()?.to_string(),
                profiles: rule.Profiles()?,
            }))
        }
    }

    pub fn allow(port: u16) -> Allowed {
        let Some(program) = program() else { return Allowed::Failed };
        let rules = read().map(|(_, rules)| rules).unwrap_or_default();
        as_administrator(&command(&rules, &program, port))
    }

    fn as_administrator(told: &str) -> Allowed {
        let wide = |text: &std::ffi::OsStr| text.encode_wide().chain([0]).collect::<Vec<u16>>();
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let netsh = wide(std::path::Path::new(&system).join(r"System32\netsh.exe").as_os_str());
        let (verb, told) = (wide("runas".as_ref()), wide(told.as_ref()));
        // SAFETY: the strings outlive the call, and the handle is closed once.
        unsafe {
            let mut ask = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOCLOSEPROCESS,
                lpVerb: verb.as_ptr(),
                lpFile: netsh.as_ptr(),
                lpParameters: told.as_ptr(),
                lpDirectory: null(),
                nShow: SW_HIDE,
                ..std::mem::zeroed()
            };
            if ShellExecuteExW(&mut ask) == 0 {
                return if GetLastError() == ERROR_CANCELLED { Allowed::Refused } else { Allowed::Failed };
            }
            let mut code = 1;
            WaitForSingleObject(ask.hProcess, INFINITE);
            GetExitCodeProcess(ask.hProcess, &mut code);
            CloseHandle(ask.hProcess);
            if code == 0 { Allowed::Done } else { Allowed::Failed }
        }
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::process::Command;

    use super::{Allowed, Firewall, mac};

    fn said(args: &[&std::ffi::OsStr]) -> String {
        let asked = Command::new("/usr/libexec/ApplicationFirewall/socketfilterfw").args(args).output();
        asked.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
    }

    pub fn look(_: u16) -> Firewall {
        let Ok(exe) = std::env::current_exe() else { return Firewall::Unknown };
        let app = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).unwrap_or(&exe);
        mac(
            &said(&["--getglobalstate".as_ref()]),
            &said(&["--getblockall".as_ref()]),
            &said(&["--getappblocked".as_ref(), app.as_os_str()]),
        )
    }

    pub fn allow(_: u16) -> Allowed {
        Allowed::Failed
    }
}

/// From the answers of `socketfilterfw` about the firewall, "Block all incoming connections" and this app.
#[cfg(any(target_os = "macos", test))]
fn mac(state: &str, block_all: &str, app: &str) -> Firewall {
    if state.contains("disabled") {
        Firewall::Open
    } else if state.contains("enabled") && (block_all.contains("block all non-essential") || app.contains("is blocked"))
    {
        Firewall::Mac
    } else {
        Firewall::Unknown
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::process::{Command, Stdio};

    use super::{Allowed, Firewall, ufw_is_on};

    const FIREWALLD: &str = "org.fedoraproject.FirewallD1";

    pub fn look(port: u16) -> Firewall {
        if ufw_is_on(&std::fs::read_to_string("/etc/ufw/ufw.conf").unwrap_or_default()) {
            return Firewall::Linux;
        }
        let owned = bus(
            &["org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus"],
            &["NameHasOwner", "s", FIREWALLD],
        );
        if owned.as_deref() != Some("b true") {
            return Firewall::Unknown;
        }
        let zones = [FIREWALLD, "/org/fedoraproject/FirewallD1", "org.fedoraproject.FirewallD1.zone"];
        let zone = crate::receiver::interface()
            .and_then(|name| bus(&zones, &["getZoneOfInterface", "s", &name]))
            .and_then(|said| Some(said.strip_prefix("s \"")?.strip_suffix('"')?.to_owned()))
            .unwrap_or_default();
        let open = bus(&zones, &["queryPort", "sss", &zone, &port.to_string(), "tcp"]);
        if zone == "trusted" || open.as_deref() == Some("b true") { Firewall::Open } else { Firewall::Linux }
    }

    fn bus(to: &[&str; 3], call: &[&str]) -> Option<String> {
        let asked = Command::new("busctl")
            .args(["--system", "--auto-start=no", "--allow-interactive-authorization=no", "--timeout=3", "call"])
            .args(to)
            .args(call)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let asked = asked.ok().filter(|o| o.status.success())?;
        Some(String::from_utf8_lossy(&asked.stdout).trim().to_owned())
    }

    pub fn allow(_: u16) -> Allowed {
        Allowed::Failed
    }
}

#[cfg(any(target_os = "linux", test))]
fn ufw_is_on(conf: &str) -> bool {
    conf.lines().any(|line| line.trim().to_lowercase().replace([' ', '"'], "") == "enabled=yes")
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod system {
    use super::{Allowed, Firewall};

    pub fn look(_: u16) -> Firewall {
        Firewall::Unknown
    }

    pub fn allow(_: u16) -> Allowed {
        Allowed::Failed
    }
}

#[cfg(test)]
mod tests {
    use super::rules::*;
    use super::*;

    const EXE: &str = r"C:\Users\Anna\AppData\Local\Mimvox\mimvox.exe";

    fn network(kind: i32) -> Profile {
        Profile { kind, on: true, lets_in: false, shut: false }
    }

    fn rule(name: &str, allows: bool, program: &str, ports: &str, profiles: i32) -> Rule {
        Rule { name: name.into(), allows, program: program.into(), ports: ports.into(), profiles }
    }

    fn judged(now: &[Profile], rules: &[Rule]) -> Firewall {
        judge(now, rules, EXE, 7862)
    }

    #[test]
    fn windows_lets_in_what_a_rule_for_this_network_allows() {
        let private = || [network(PRIVATE)];
        assert_eq!(judged(&private(), &[]), Firewall::Windows);
        assert_eq!(judged(&[network(PUBLIC)], &[]), Firewall::WindowsPublic);
        let ours = |ports: &str, profiles| [rule("Mimvox", true, &EXE.to_uppercase(), ports, profiles)];
        for ports in ["", "*", "7862", "80, 7000-8000"] {
            assert_eq!(judged(&private(), &ours(ports, PRIVATE)), Firewall::Open, "{ports}");
        }
        for ports in ["80", "RPC", "8000-9000", "78620"] {
            assert_eq!(judged(&private(), &ours(ports, PRIVATE)), Firewall::Windows, "{ports}");
        }
        assert_eq!(judged(&[network(PUBLIC)], &ours("7862", PRIVATE)), Firewall::WindowsPublic);
        assert_eq!(judged(&private(), &[rule("Other", true, r"C:\other.exe", "", i32::MAX)]), Firewall::Windows);
        assert_eq!(judged(&private(), &[rule("Port", true, "", "7862", i32::MAX)]), Firewall::Open);
        assert_eq!(judged(&[network(PRIVATE), network(PUBLIC)], &ours("7862", PRIVATE)), Firewall::Open);
    }

    #[test]
    fn a_rule_that_blocks_wins_and_a_firewall_that_is_off_lets_all_in() {
        let both = [rule("Mimvox", true, EXE, "7862", PRIVATE), rule("Mimvox", false, EXE, "*", PRIVATE)];
        assert_eq!(judged(&[network(PRIVATE)], &both), Firewall::Windows);
        assert_eq!(judged(&[Profile { on: false, ..network(PUBLIC) }], &both), Firewall::Open);
        let lets_in = || [Profile { lets_in: true, ..network(PRIVATE) }];
        assert_eq!(judged(&lets_in(), &[]), Firewall::Open);
        assert_eq!(judged(&lets_in(), &both), Firewall::Windows);
        assert_eq!(judged(&[Profile { shut: true, ..network(PRIVATE) }], &both[..1]), Firewall::Unknown);
        assert_eq!(judged(&[], &[]), Firewall::Unknown);
    }

    #[test]
    fn allow_adds_one_rule_or_turns_the_blocking_one_around() {
        let how = "action=allow protocol=TCP localport=7862 profile=private";
        assert_eq!(
            command(&[rule("Other", false, r"C:\other.exe", "", i32::MAX)], EXE, 7862),
            format!("advfirewall firewall add rule name=\"Mimvox\" dir=in program=\"{EXE}\" {how}")
        );
        assert_eq!(
            command(&[rule("mimvox.exe", false, EXE, "*", PRIVATE)], EXE, 7862),
            format!(
                "advfirewall firewall set rule name=\"mimvox.exe\" dir=in program=\"{EXE}\" protocol=TCP new {how}"
            )
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "changes the firewall, for a machine that is thrown away: cargo test -- --ignored, as administrator"]
    fn windows_takes_the_command_of_allow() {
        use std::os::windows::process::CommandExt;
        const TRIED: &str = r"C:\Mimvox tried & gone\mimvox.exe";
        let netsh = |told: &str| std::process::Command::new("netsh").raw_arg(told).status().unwrap().success();
        let rules = || system::read().unwrap().1;
        let judged = || judge(&[network(PRIVATE)], &rules(), TRIED, 7862);
        let only_those = format!("advfirewall firewall delete rule name=all program=\"{TRIED}\"");
        assert_eq!(judged(), Firewall::Windows);
        assert!(netsh(&command(&rules(), TRIED, 7862)));
        assert_eq!(judged(), Firewall::Open);
        assert!(netsh(&only_those));
        for protocol in ["TCP", "UDP"] {
            assert!(netsh(&format!(
                "advfirewall firewall add rule name=\"mimvox.exe\" dir=in program=\"{TRIED}\" action=block \
                 protocol={protocol} profile=private"
            )));
        }
        assert_eq!(judged(), Firewall::Windows);
        assert!(netsh(&command(&rules(), TRIED, 7862)));
        let after = judged();
        assert!(netsh(&only_those));
        assert_eq!(after, Firewall::Open);
    }

    #[test]
    fn the_answers_of_macos_and_linux_are_read() {
        let on = "Firewall is enabled. (State = 1)\n";
        let some = "Firewall has block all state set to disabled.\n";
        let app = "Incoming connection to the application is ";
        for (state, all, app, found) in [
            ("Firewall is disabled. (State = 0)\n", some, format!("{app}blocked"), Firewall::Open),
            (on, some, format!("{app}blocked\n"), Firewall::Mac),
            (on, some, format!("{app}permitted\n"), Firewall::Unknown),
            (on, some, "The application is not part of the firewall\n".into(), Firewall::Unknown),
            (on, "Firewall is set to block all non-essential incoming connections\n", String::new(), Firewall::Mac),
            ("", "", String::new(), Firewall::Unknown),
        ] {
            assert_eq!(mac(state, all, &app), found, "{state}{all}{app}");
        }
        assert!(ufw_is_on("# ENABLED=no\nENABLED=yes\nLOGLEVEL=low\n"));
        assert!(!ufw_is_on("# ENABLED=yes\nENABLED=no\n") && !ufw_is_on(""));
    }
}
