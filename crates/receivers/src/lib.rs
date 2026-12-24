//! Speech made on other computers and cards for one Mimvox: docs/protocol/11-receivers.md.

pub mod address;
pub mod bridge;
pub mod channel;
pub mod code;
pub mod files;
pub mod firewall;
pub mod link;
mod reach;
pub mod receiver;
pub mod through;
pub mod wire;

pub const PORT: u16 = 7862;
/// How long both sides keep the blocks of a connection that broke, and a receiver the clips and trained voices.
pub const KEEP: std::time::Duration = std::time::Duration::from_secs(120);
pub const PROTOCOL: u32 = 1;
