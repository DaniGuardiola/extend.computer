//! Lets a paired device share its keyboard and mouse with this computer, with
//! or without a desktop session. The same file is the service, its command
//! line and its input helper.
mod commands;
mod install;
mod ipc;
mod paths;
mod service;
mod state;
mod symbols;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    version,
    about = "Lets a paired device share its keyboard and mouse with this computer."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Install and start the receiver for this user
    Install,
    /// Stop and remove the receiver
    Uninstall {
        /// Also delete this computer's identity and pairings
        #[arg(long)]
        purge: bool,
    },
    /// Pair with another device
    Pair {
        /// Show a code to enter on the other device if it can't find this computer
        #[arg(long)]
        code: bool,
        /// Print one JSON object per line and read yes or no from standard input
        #[arg(long)]
        json: bool,
    },
    /// List the paired devices
    Devices {
        #[arg(long)]
        json: bool,
    },
    /// Remove a paired device
    Unpair {
        /// The device's name, or the start of its id
        device: String,
    },
    /// Show or change this computer's name on other devices
    Name {
        /// The new name; an empty name restores the default
        name: Option<String>,
    },
    /// Show whether this computer can be controlled
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Run the receiver in the foreground, as the installed service does
    Run,
}

fn main() -> Result<()> {
    // The engine starts its helper as `<path> inject-control`.
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    if arguments
        .first()
        .is_some_and(|mode| mode == "inject-control")
    {
        let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
        return extend_computer_linux_input::run(&arguments);
    }
    match Cli::parse().command {
        Command::Install => install::install(),
        Command::Uninstall { purge } => install::uninstall(purge),
        Command::Pair { code, json } => commands::pair(code, json),
        Command::Devices { json } => commands::devices(json),
        Command::Unpair { device } => commands::unpair(&device),
        Command::Name { name } => commands::name(name),
        Command::Status { json } => commands::status(json),
        Command::Run => service::run(),
    }
}
