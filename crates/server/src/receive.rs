use anyhow::{Context, anyhow, bail};
use clap::Args;
use mimvox_api::Hub;
use mimvox_engine_client::EngineConfig;
use mimvox_engine_client::path::FullPath;
use mimvox_licence::Mode;
use mimvox_receivers::firewall::{self, Firewall};
use mimvox_receivers::receiver::{Failure, Listen, Receiver, Status, computer_name, own_addresses};
use mimvox_receivers::through::{self, Standing};
use mimvox_receivers::{address, code};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio_util::sync::CancellationToken;

use crate::{engine, log_engine, stop_engine, supervise, voices};

/// Stands in the line where the user has to write this computer's address.
const ADDRESS: &str = "ADDRESS";

#[derive(Args)]
pub struct Options {
    /// Port to listen on, at every address of this computer.
    #[arg(long, default_value_t = mimvox_receivers::PORT)]
    port: u16,
    /// What the other computer shows this one as (default: the name of this computer).
    #[arg(long)]
    name: Option<String>,
    /// Make a new code; computers that have the old one no longer get in.
    #[arg(long)]
    new_code: bool,
}

pub async fn run(options: &Options, data_dir: FullPath) -> anyhow::Result<()> {
    let cfg = EngineConfig::discover_in(Some(data_dir.clone()))?;
    if let Some(warning) = voices::missing_for_a_host(&data_dir) {
        eprintln!("mimvox-server: {warning}");
    }
    let (hub, exits) = Hub::new();
    // Before the code is touched: the engine's lock says whether another Mimvox uses this data folder. A computer that
    // helps needs no licence: the host has it, and says of each block what it must obey.
    let starting = engine::start(&cfg, &hub, Mode::Personal)?;
    tokio::spawn(log_engine(hub.clone(), data_dir.clone()));
    let stop = CancellationToken::new();
    let mut supervisor = tokio::spawn(supervise(hub.clone(), cfg, Mode::Personal, starting, exits, stop.clone()));

    let outcome = tokio::select! {
        _ = mimvox_api::shutdown_signal() => Ok(()),
        r = &mut supervisor => r.map_err(anyhow::Error::from).and_then(|r| r),
        r = listen(options, &data_dir, &hub) => r,
    };
    eprintln!("mimvox-server: stopping");
    stop.cancel();
    supervisor.abort();
    if let Some(engine) = hub.take_engine() {
        tokio::task::spawn_blocking(move || stop_engine(engine)).await?;
    }
    through::left().await;
    outcome
}

async fn listen(options: &Options, data_dir: &FullPath, hub: &Hub) -> anyhow::Result<()> {
    let code = if options.new_code { code::rotate(data_dir) } else { code::load_or_create(data_dir) }
        .context("cannot read or write the code")?;
    let (tell, mut statuses) = unbounded_channel();
    let receiver = Receiver::start(&tokio::runtime::Handle::current(), hub.clone(), move |s| drop(tell.send(s)));
    let name = options.name.clone().unwrap_or_else(computer_name);
    let meeting = through::meeting();
    let alone = meeting.is_some();
    receiver.apply(Some(Listen { port: options.port, code: code.clone(), name, data_dir: data_dir.clone(), meeting }));
    let port = match statuses.recv().await {
        Some(Status::Listening(addr, _)) => addr.port(),
        Some(Status::Failed(failure)) => return Err(why(failure)),
        other => bail!("the receiver did not start ({other:?})"),
    };

    let own = if voices::image_parts().is_some() { Vec::new() } else { own_addresses() };
    let mut hosts = own.iter().map(ToString::to_string);
    println!("{}", address::line(&hosts.next().unwrap_or_else(|| ADDRESS.into()), port, &code));
    eprintln!("mimvox-server: the line above lets a host in; it holds the code, so give it to nobody else");
    let others: Vec<String> = hosts.collect();
    if own.is_empty() {
        eprintln!(
            "mimvox-server: write the address of this computer in place of {ADDRESS}, and another port in place of \
             {port} if that is the one open to the outside"
        );
    } else if !others.is_empty() {
        eprintln!("mimvox-server: other addresses of this computer: {}", others.join(", "));
    }
    if alone {
        eprintln!(
            "mimvox-server: from any network the code alone is enough, the part after the last /, \
             with the internet on both computers"
        );
    }
    if let Some(said) = in_the_way(tokio::task::spawn_blocking(move || firewall::look(port)).await?, port) {
        eprintln!("mimvox-server: {said}");
    }
    follow(&mut statuses).await
}

fn in_the_way(found: Firewall, port: u16) -> Option<String> {
    Some(match found {
        Firewall::Open | Firewall::Unknown => return None,
        Firewall::Windows => {
            "Windows Firewall lets no other computer in: allow this program in it for private networks, \
             under \"Allow an app through firewall\""
                .into()
        }
        Firewall::WindowsPublic => {
            "Windows Firewall lets no other computer in, because this network is set to public: \
             if it is your own, set it to private, and allow this program for private networks"
                .into()
        }
        Firewall::Mac => "the firewall of this Mac lets no other computer in: allow incoming connections for this \
             program in its options"
            .into(),
        Firewall::Linux => {
            format!("this computer has a firewall: a host gets in only when it lets TCP port {port} through")
        }
    })
}

fn why(failure: Failure) -> anyhow::Error {
    match failure {
        Failure::PortInUse(port) => anyhow!("port {port} is in use by another program; choose another with --port"),
        Failure::PortDenied(port) => anyhow!("no permission to use port {port}; choose another with --port"),
        Failure::PortUnusable(port) => anyhow!("port {port} cannot be used; choose another with --port"),
    }
}

async fn follow(statuses: &mut UnboundedReceiver<Status>) -> anyhow::Result<()> {
    let mut host: Option<String> = None;
    let mut before = None;
    while let Some(status) = statuses.recv().await {
        let now = match status {
            Status::Connected { name } | Status::Working { name } => Some(name),
            Status::Listening(_, standing) => {
                if standing != before {
                    match standing {
                        Some(Standing::NoAnswer) => eprintln!(
                            "mimvox-server: the server that joins two networks does not answer; \
                             hosts need the whole address for now"
                        ),
                        Some(Standing::Blocked) => eprintln!(
                            "mimvox-server: a host looked for this computer, and the networks let no direct \
                             connection through; it needs the whole address and an open port"
                        ),
                        Some(Standing::Known) if before == Some(Standing::NoAnswer) => {
                            eprintln!("mimvox-server: the server that joins two networks answers again");
                        }
                        _ => {}
                    }
                    before = standing;
                }
                None
            }
            Status::Off => None,
            Status::Failed(failure) => return Err(why(failure)),
        };
        if now != host {
            match (&now, &host) {
                (Some(name), _) => eprintln!("mimvox-server: {name} is connected"),
                (None, Some(name)) => eprintln!("mimvox-server: {name} has left"),
                (None, None) => {}
            }
            host = now;
        }
    }
    bail!("the receiver stopped")
}
