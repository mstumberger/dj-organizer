#[cfg(unix)]
use std::io::{IsTerminal, Write, stdin, stdout};
use std::path::{Path, PathBuf};

#[cfg(unix)]
use anyhow::Context;
use anyhow::{bail, ensure};
use clap::Subcommand;
use dj_organizer_core::{Library, MasterLayout};
use dj_organizer_export::bridge::{self, Bridge, Progress, Target};
use dj_organizer_usb::{drive::Drive, mounts, printable};
#[cfg(unix)]
use dj_organizer_usb::{
    drive::{approve, judge, precious, reasons, short_name},
    eject, format,
    udisks::Udisks,
};

#[derive(Subcommand)]
pub enum Command {
    /// List USB drives and whether they may be formatted. Changes nothing.
    Drives,
    /// ERASE a USB stick and make it ready for CDJs (MBR, FAT32, 32 KB clusters).
    Format {
        /// The whole drive as `dj-organizer drives` shows it, for example /dev/sdx.
        device: PathBuf,
        /// Name of the stick, up to 11 letters and digits.
        #[arg(long, default_value = "DJORGANIZER")]
        label: String,
        /// Needed for a stick that holds a rekordbox export, or whose content cannot be seen.
        #[arg(long)]
        erase_export: bool,
    },
    /// Write everything out, close a USB stick and switch it off, so it can be unplugged.
    Eject {
        /// The whole drive as `dj-organizer drives` shows it, for example /dev/sdx.
        device: PathBuf,
    },
    /// Copy playlists to a stick for CDJs and check the result. Other playlists on it stay.
    Export {
        #[arg(required = true)]
        playlists: Vec<String>,
        #[cfg_attr(
            unix,
            doc = "Where the stick is mounted, for example /run/media/me/DJORGANIZER."
        )]
        #[cfg_attr(windows, doc = "The drive of the stick, for example E:")]
        #[arg(long, value_name = "MOUNT")]
        to: PathBuf,
    },
}

pub fn run(layout: &MasterLayout, command: Command) -> anyhow::Result<()> {
    match command {
        Command::Drives => drives(layout),
        Command::Format {
            device,
            label,
            erase_export,
        } => erase(layout, &device, &label, erase_export),
        Command::Eject { device } => close(layout, &device),
        Command::Export { playlists, to } => export(layout, &playlists, &to),
    }
}

#[cfg(windows)]
fn drives(_: &MasterLayout) -> anyhow::Result<()> {
    let sticks = mounts::sticks()?;
    for stick in &sticks {
        print!("{}", describe(stick));
    }
    println!("{} sticks; other drives are never offered", sticks.len());
    Ok(())
}

#[cfg(windows)]
fn erase(_: &MasterLayout, _: &Path, _: &str, _: bool) -> anyhow::Result<()> {
    bail!(
        "formatting is not available on Windows yet, nothing was erased. Players need an MBR table and \
         FAT32: format the stick in Windows Explorer with FAT32 and 32 kilobytes"
    )
}

#[cfg(windows)]
fn close(_: &MasterLayout, _: &Path) -> anyhow::Result<()> {
    bail!("ejecting is not available on Windows yet: use \"Safely Remove Hardware\" of Windows")
}

/// Paths a formatted drive must not hold. Links are followed, so a master folder that is
/// linked onto a USB drive counts too.
#[cfg(unix)]
fn protected(layout: &MasterLayout) -> Vec<PathBuf> {
    let root = layout.root().to_owned();
    let real = root.canonicalize().ok();
    std::iter::once(root).chain(real).collect()
}

fn size(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

fn describe(drive: &Drive) -> String {
    let id = &drive.identity;
    let mut text = format!(
        "{}  {} {}\n  serial {}, {}\n",
        id.device.display(),
        drive.vendor,
        drive.model,
        id.serial,
        size(id.size)
    );
    for v in &drive.volumes {
        if v.kind.is_empty() && v.mounts.is_empty() {
            continue;
        }
        let used = v
            .used
            .map_or("used space unknown".into(), |u| format!("{} used", size(u)));
        text += &format!(
            "  {}: {} {:?}, {}, {used}\n",
            v.device.display(),
            v.kind,
            v.label,
            size(v.size)
        );
        for m in &v.mounts {
            text += &format!("    open at {}", m.display());
            if m.join("PIONEER/rekordbox").is_dir() {
                text += ", HOLDS A REKORDBOX EXPORT";
            }
            text += "\n";
        }
    }
    // Line by line, because names on a drive are not ours and may hold control characters.
    text.lines().map(|l| printable(l) + "\n").collect()
}

#[cfg(unix)]
fn drives(layout: &MasterLayout) -> anyhow::Result<()> {
    let all = Udisks::connect()?.drives()?;
    let usb: Vec<&Drive> = all.iter().filter(|d| d.bus == "usb").collect();
    for drive in &usb {
        print!("{}", describe(drive));
        let why = judge(drive, &all, &protected(layout));
        if why.is_empty() {
            println!("  can be formatted");
        } else {
            println!("  is never formatted: {}", printable(&reasons(&why)));
        }
    }
    println!(
        "{} USB drives; {} other drives are never offered",
        usb.len(),
        all.len() - usb.len()
    );
    Ok(())
}

#[cfg(unix)]
fn erase(
    layout: &MasterLayout,
    device: &Path,
    label: &str,
    erase_export: bool,
) -> anyhow::Result<()> {
    let label = format::label(label)?;
    let udisks = Udisks::connect()?;
    let all = udisks.drives()?;
    let shown = printable(&device.display().to_string());
    let drive = all
        .iter()
        .find(|d| d.identity.device == device)
        .with_context(|| format!("{shown} is not a whole drive; see `dj-organizer drives`"))?;
    let protected = protected(layout);
    let why = judge(drive, &all, &protected);
    if !why.is_empty() {
        bail!("{shown} is not formatted: {}", printable(&reasons(&why)));
    }
    if let Some(why) = precious(drive).filter(|_| !erase_export) {
        bail!(
            "{shown} is not formatted: {}. To erase it anyway, add --erase-export",
            printable(&why)
        );
    }
    // Never from a pipe or a script: a person has to read what is erased.
    ensure!(
        stdin().is_terminal() && stdout().is_terminal(),
        "format asks you to confirm, so it only runs in a terminal"
    );
    print!("{}", describe(drive));
    if format::needs_password(drive.identity.size) {
        println!(
            "Sticks up to 32 GB need your password for 32 KB clusters; the system asks for it."
        );
    }
    println!("EVERYTHING on this drive will be erased and cannot be brought back.");
    print!("Type {} to erase it: ", short_name(drive));
    stdout().flush()?;
    let mut typed = String::new();
    stdin().read_line(&mut typed)?;
    let approved = approve(drive, &all, &protected, typed.trim()).map_err(anyhow::Error::msg)?;
    println!("Erasing. Do not unplug.");
    let report = format::format(&udisks, &approved, &protected, &label)?;
    println!(
        "Done and checked: {label}, {}, {} KB clusters, open at {}",
        size(report.capacity),
        report.cluster / 1024,
        printable(&report.mount.display().to_string())
    );
    Ok(())
}

/// `E:` alone would mean the folder that is open on it.
fn typed_stick(to: &Path) -> PathBuf {
    match to.to_str() {
        Some(text) if cfg!(windows) && text.len() == 2 && text.ends_with(':') => {
            format!(r"{text}\").into()
        }
        _ => to.to_owned(),
    }
}

/// Errors with names from a drive or from tracks in them, safe to print.
fn clean(e: anyhow::Error) -> anyhow::Error {
    let lines: Vec<String> = format!("{e:#}").lines().map(printable).collect();
    anyhow::Error::msg(lines.join("\n"))
}

#[cfg(unix)]
fn close(layout: &MasterLayout, device: &Path) -> anyhow::Result<()> {
    let udisks = Udisks::connect()?;
    let all = udisks.drives()?;
    let shown = printable(&device.display().to_string());
    let drive = all
        .iter()
        .find(|d| d.identity.device == device)
        .with_context(|| format!("{shown} is not a whole drive; see `dj-organizer drives`"))?;
    let protected = protected(layout);
    let why = eject::refusals(drive, &protected);
    if !why.is_empty() {
        bail!("{shown} is not ejected: {}", printable(&reasons(&why)));
    }
    print!("{}", describe(drive));
    println!("Ejecting. Do not unplug yet.");
    let done = eject::eject(&udisks, &drive.identity, &protected).map_err(clean)?;
    println!("{}", printable(&done.to_string()));
    Ok(())
}

fn export(layout: &MasterLayout, playlists: &[String], to: &Path) -> anyhow::Result<()> {
    let mount = mounts::stick(&typed_stick(to))?;
    let bridge = Bridge::find()?;
    ensure!(
        layout.database().is_file(),
        "there is no library yet, run `dj-organizer scan`"
    );
    let library = Library::open(&layout.database())?;
    let job = bridge::plan(&library, playlists).map_err(clean)?;
    let space = mounts::space(&mount)?;
    let target = Target {
        mount: mount.clone(),
        free: space.free,
        cluster: space.cluster,
    };
    let work = layout.root().join(".dj-organizer");
    let mut show = |p: Progress| {
        eprintln!(
            "{} {}/{} {}",
            printable(&p.step),
            p.done,
            p.total,
            printable(&p.message)
        );
    };
    let result = bridge.export(&job, &target, &work, &mut show);
    // Also after an error: what was written should be on the stick before somebody pulls it.
    let flushed = mounts::flush(&mount);
    let report = result.map_err(clean)?;
    flushed?;
    for note in &report.notes {
        println!("note: {}", printable(note));
    }
    if let Some(backup) = &report.backup {
        println!(
            "the stick's old databases are in {}",
            printable(&backup.display().to_string())
        );
    }
    println!(
        "{} playlists with {} tracks are on the stick and checked. {}",
        report.playlists,
        report.tracks,
        if cfg!(windows) {
            "Use \"Safely Remove Hardware\" of Windows before you unplug it."
        } else {
            "Run `dj-organizer eject <device>` before you unplug it (`dj-organizer drives` shows the device)."
        }
    );
    Ok(())
}
