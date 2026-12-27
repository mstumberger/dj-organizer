//! dj-organizer: one master folder, rising harmonic sets, CDJ sticks.

mod library;
mod music;
mod stick;

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use dj_organizer_core::MasterLayout;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Master folder.
    #[arg(
        long,
        global = true,
        env = "DJ_ORGANIZER_HOME",
        default_value = "/mnt/wd2tb/DJ"
    )]
    home: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(flatten)]
    Library(library::Command),
    #[command(flatten)]
    Music(music::Command),
    #[command(flatten)]
    Stick(stick::Command),
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let layout = MasterLayout::new(cli.home);
    match cli.command {
        Command::Library(c) => library::run(&layout, c),
        Command::Music(c) => music::run(&layout, c),
        Command::Stick(c) => stick::run(&layout, c),
    }
}
