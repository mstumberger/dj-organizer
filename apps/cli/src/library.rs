use std::{
    collections::BTreeSet,
    fs,
    io::{IsTerminal, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, bail, ensure};
use clap::Subcommand;
use dj_organizer_core::{MasterLayout, paths};
use dj_organizer_dedupe::{
    RunReport, Session, groups,
    plan::{Plan, PlanOptions, Target, plan},
    playlists, report, runs,
};
use dj_organizer_export::names::{printable, printable_path};
use dj_organizer_scan::{
    Progress, ScanOptions,
    files::{Mounts, bytes_path},
    scan,
};

#[derive(Subcommand)]
pub enum Command {
    /// Find music below these folders and record it. Never changes a music file.
    Scan {
        #[arg(required = true)]
        dirs: Vec<PathBuf>,
        /// List what is left out and why.
        #[arg(long)]
        show_skipped: bool,
    },
    /// Show copies. Never changes a music file.
    Dups {
        /// Also compare how the tracks sound (reads every file once; slow the first time).
        #[arg(long)]
        fingerprint: bool,
        /// Write the full report as a web page.
        #[arg(long, value_name = "FILE.html")]
        html: Option<PathBuf>,
        /// Write the full report as a table.
        #[arg(long, value_name = "FILE.csv")]
        csv: Option<PathBuf>,
    },
    /// Playlists: folders become lists.
    #[command(subcommand)]
    Playlists(Playlists),
    /// Move every track into the master folder once, copies to quarantine. Only shows the plan by default.
    Organize {
        /// Only files below these folders. Default: everything scanned.
        dirs: Vec<PathBuf>,
        /// Show the plan and change nothing (the default).
        #[arg(long, conflicts_with = "apply")]
        dry_run: bool,
        /// Carry the plan out.
        #[arg(long)]
        apply: bool,
        /// File with the ids of the level 3 groups you confirm, one per line.
        #[arg(long, value_name = "FILE")]
        confirmed: Option<PathBuf>,
        /// Go on although folders with copies are not playlists yet.
        #[arg(long)]
        no_playlists: bool,
    },
    /// Put back everything one run moved.
    Undo {
        run: i64,
        /// Also move back files that were changed after the run.
        #[arg(long)]
        changed: bool,
    },
    /// List the runs.
    Runs,
    /// Delete the quarantined copies of one run for good. Asks first.
    Purge { run: i64 },
}

#[derive(Subcommand)]
pub enum Playlists {
    /// Make a playlist from every folder with music below these folders.
    Import {
        #[arg(required = true)]
        dirs: Vec<PathBuf>,
    },
    /// Show all playlists.
    List,
    /// Write all playlists to Playlists/*.m3u8 again.
    Write,
}

pub fn run(layout: &MasterLayout, command: Command) -> anyhow::Result<()> {
    // Errors name files; their names must not reach the terminal raw.
    execute(layout, command).map_err(|e| anyhow::anyhow!(printable(&format!("{e:#}"))))
}

fn execute(layout: &MasterLayout, command: Command) -> anyhow::Result<()> {
    if let Command::Scan { .. } = command
        && !layout.root().exists()
    {
        // Only one level: a missing parent means a missing drive or a typing error.
        fs::create_dir(layout.root())
            .with_context(|| format!("creating the master folder {}", layout.root().display()))?;
        println!("Created {}", printable_path(layout.root()));
    }
    let mut s = Session::open(layout)?;
    show("Note", &s.recovered);
    match command {
        Command::Scan { dirs, show_skipped } => run_scan(&mut s, &given(dirs), show_skipped),
        Command::Dups {
            fingerprint,
            html,
            csv,
        } => run_dups(&mut s, fingerprint, html.as_deref(), csv.as_deref()),
        Command::Playlists(c) => run_playlists(&mut s, c),
        Command::Organize {
            dirs,
            dry_run: _,
            apply,
            confirmed,
            no_playlists,
        } => {
            let opt = PlanOptions {
                from: given(dirs)
                    .iter()
                    .map(|d| d.canonicalize().with_context(|| d.display().to_string()))
                    .collect::<Result<_, _>>()?,
                confirmed: confirmed
                    .as_deref()
                    .map(read_ids)
                    .transpose()?
                    .unwrap_or_default(),
            };
            organize(&mut s, &opt, apply, no_playlists)
        }
        Command::Undo { run, changed } => {
            let r = s.undo(run, changed, &mut progress("Moving back"))?;
            println!("Run {run}: {} files are back.", r.moved);
            finish(&r, "stayed where they are");
            Ok(())
        }
        Command::Runs => {
            for r in runs(s.lib.conn())? {
                println!(
                    "{:>4}  {}  {:<8}  {} moved, {} of them to quarantine ({})",
                    r.id,
                    r.started,
                    r.state,
                    r.moved,
                    r.quarantined,
                    size(r.quarantined_bytes)
                );
            }
            Ok(())
        }
        Command::Purge { run } => purge(&mut s, run),
    }
}

/// Folders from the command line.
fn given(dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    dirs.into_iter().map(paths::given).collect()
}

fn run_scan(s: &mut Session, dirs: &[PathBuf], show_skipped: bool) -> anyhow::Result<()> {
    let root = s.layout.root();
    let opt = ScanOptions {
        excluded: vec![
            root.join("_quarantine"),
            root.join(".dj-organizer"),
            s.layout.playlists(),
        ],
        mounts: Mounts::read()?,
        progress: &mut scan_progress(),
    };
    let r = scan(&mut s.lib, dirs, opt)?;
    println!(
        "{} files found: {} read, {} unchanged, {} left out, {} could not be read, {} now missing.",
        r.found, r.read, r.unchanged, r.skipped, r.broken, r.missing
    );
    show("Warning", &r.warnings);
    if show_skipped {
        let mut q = s.lib.conn().prepare(
            "SELECT coalesce(scan_error, skip_reason), path FROM files
             WHERE state='present' AND (scan_error IS NOT NULL OR skip_reason IS NOT NULL) ORDER BY 1, 2",
        )?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let (why, path): (String, Vec<u8>) = (r.get(0)?, r.get(1)?);
            println!("{}: {}", printable(&why), printable_path(&bytes_path(path)));
        }
    } else if r.skipped + r.broken > 0 {
        println!("See them with --show-skipped.");
    }
    Ok(())
}

fn run_dups(
    s: &mut Session,
    fingerprint: bool,
    html: Option<&Path>,
    csv: Option<&Path>,
) -> anyhow::Result<()> {
    // Checked before hours of work, and so that a slip cannot replace a music file.
    for (file, ext) in [(html, "html"), (csv, "csv")] {
        ensure!(
            file.is_none_or(|f| f.extension().is_some_and(|e| e == ext)),
            "the --{ext} file must end in .{ext}"
        );
    }
    let tracks = s.layout.tracks();
    let h = groups::hash_candidates(&mut s.lib, &tracks, &mut progress("Comparing contents"))?;
    failed(&h);
    if fingerprint {
        let h = groups::fingerprint_units(&mut s.lib, &tracks, &mut progress("Listening"))?;
        failed(&h);
    }
    let f = groups::find(&s.lib, &tracks)?;
    let copies = |level| {
        let all = f.exact.iter().flat_map(|g| &g.copies);
        all.filter(|c| c.1 == level).count()
    };
    println!("1. Same file:                  {} copies", copies(1));
    println!("2. Same audio, other tags:     {} copies", copies(2));
    println!("   Levels 1 and 2 would free   {}", size(f.exact_bytes()));
    if fingerprint || !f.similar.is_empty() {
        println!("3. Same recording, to confirm: {} groups", f.similar.len());
    } else {
        println!("3. Same recording:             not checked, add --fingerprint");
    }
    println!("4. Same name only, a hint:     {} groups", f.names.len());
    if !f.links.is_empty() {
        println!(
            "{} further names of the same file (hard links) are not copies.",
            f.links.len()
        );
    }
    stale(&f.stale);
    for (file, text) in [(html, report::html(&f)), (csv, report::csv(&f))] {
        if let Some(file) = file {
            fs::write(file, text).with_context(|| file.display().to_string())?;
            println!("Wrote {}", printable_path(file));
        }
    }
    Ok(())
}

fn run_playlists(s: &mut Session, command: Playlists) -> anyhow::Result<()> {
    match command {
        Playlists::Import { dirs } => {
            let r = playlists::import(&mut s.lib, &s.layout, &given(dirs))?;
            for (name, n) in &r.lists {
                println!("{n:>5}  {}", printable(name));
            }
            println!("{} playlists.", r.lists.len());
            show("Warning", &r.warnings);
        }
        Playlists::List => {
            for l in playlists::list(s.lib.conn())? {
                println!("{:>5}  {}", l.tracks, printable(&l.name));
            }
            return Ok(());
        }
        Playlists::Write => {}
    }
    show("Warning", &playlists::write_all(s.lib.conn(), &s.layout)?);
    println!("Lists are in {}", printable_path(&s.layout.playlists()));
    Ok(())
}

fn organize(
    s: &mut Session,
    opt: &PlanOptions,
    apply: bool,
    no_playlists: bool,
) -> anyhow::Result<()> {
    let tracks = s.layout.tracks();
    let h = groups::hash_candidates(&mut s.lib, &tracks, &mut progress("Comparing contents"))?;
    failed(&h);
    let p = plan(&s.lib, &s.layout, opt)?;
    if !apply {
        print_plan(&p, s.layout.root())?;
    }
    let copies = p
        .moves
        .iter()
        .filter(|m| matches!(m.target, Target::Quarantine { .. }))
        .count();
    println!(
        "{} files into Tracks, {copies} copies to quarantine.",
        p.moves.len() - copies
    );
    stale(&p.stale);
    if !p.loose.is_empty() {
        println!(
            "{} files are in {} folders without copies that are not playlists; their order is not recorded.",
            p.loose.values().sum::<usize>(),
            p.loose.len()
        );
    }
    if !p.not_imported.is_empty() {
        println!("These folders hold copies and are not playlists yet:");
        for d in &p.not_imported {
            println!("  {}", printable_path(d));
        }
        if apply && !no_playlists {
            bail!(
                "nothing was moved: run `playlists import` on these folders first, or add --no-playlists"
            );
        }
    }
    if !apply {
        println!("Nothing was moved. Add --apply to do it.");
        return Ok(());
    }
    let r = s.apply(&p, &mut progress("Moving"))?;
    if r.run == 0 {
        println!("Nothing to do.");
    } else {
        println!(
            "Run {}: {} files moved. Take it back with: undo {}",
            r.run, r.moved, r.run
        );
    }
    finish(&r, "were left where they are");
    Ok(())
}

fn print_plan(p: &Plan, root: &Path) -> anyhow::Result<()> {
    let mut out = std::io::stdout().lock();
    for m in &p.moves {
        let from = printable_path(&m.track.path);
        match &m.target {
            Target::Track(to) => {
                let to = to.strip_prefix(root).unwrap_or(to);
                writeln!(out, "track  {from}\n    -> {}", printable_path(to))?;
            }
            Target::Quarantine { level, .. } => writeln!(out, "copy{level}  {from}")?,
        }
    }
    Ok(())
}

fn purge(s: &mut Session, run: i64) -> anyhow::Result<()> {
    let all = runs(s.lib.conn())?;
    let r = all
        .iter()
        .find(|r| r.id == run)
        .with_context(|| format!("there is no run {run}"))?;
    if r.quarantined == 0 {
        println!("Run {run} has nothing in quarantine.");
        return Ok(());
    }
    println!(
        "This deletes {} copies ({}) for good. After that, run {run} cannot be undone.",
        r.quarantined,
        size(r.quarantined_bytes)
    );
    print!("Type the run number to go on: ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    if line.trim() != run.to_string() {
        bail!("nothing was deleted");
    }
    let r = s.purge(run)?;
    println!("{} copies deleted.", r.moved);
    finish(&r, "were not deleted");
    Ok(())
}

fn read_ids(file: &Path) -> anyhow::Result<BTreeSet<String>> {
    let text = fs::read_to_string(file).with_context(|| file.display().to_string())?;
    Ok(text
        .lines()
        .filter_map(|l| l.split('#').next()?.split_whitespace().next())
        .map(str::to_owned)
        .collect())
}

fn finish(r: &RunReport, what: &str) {
    if !r.skipped.is_empty() {
        println!("{} files {what}:", r.skipped.len());
        for (p, why) in &r.skipped {
            println!("  {}: {}", printable_path(p), printable(why));
        }
    }
    show("Warning", &r.problems);
}

fn failed(h: &groups::Hashed) {
    for (p, why) in &h.failed {
        println!("Warning: {}: {}", printable_path(p), printable(why));
    }
}

fn stale(files: &[PathBuf]) {
    if !files.is_empty() {
        println!(
            "{} files changed or are gone since the last scan and are left out; scan again.",
            files.len()
        );
    }
}

fn show(kind: &str, lines: &[String]) {
    for l in lines {
        println!("{kind}: {}", printable(l));
    }
}

fn size(bytes: i64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

/// Both phases of a scan on one line of the terminal each.
fn scan_progress() -> impl FnMut(Progress) {
    let shown = std::io::stderr().is_terminal();
    // Older consoles of Windows clear a line only after they are told to understand that.
    #[cfg(windows)]
    let shown = shown && anstyle_query::windows::enable_ansi_colors() == Some(true);
    let mut looking = false;
    move |p| {
        if !shown {
            return;
        }
        match p {
            Progress::Looking { current, .. } => {
                looking = true;
                eprint!("\r\x1b[K{}", p.line(&printable_path(current)));
            }
            Progress::Reading { done, total } => {
                if std::mem::take(&mut looking) {
                    eprintln!();
                }
                if total > 0 {
                    eprint!("\r\x1b[K{}", p.line(""));
                    if done >= total {
                        eprintln!();
                    }
                }
            }
        }
    }
}

fn progress(what: &'static str) -> impl FnMut(usize, usize) {
    let shown = std::io::stderr().is_terminal();
    move |done, total| {
        if shown && total > 0 {
            eprint!("\r{what}: {done} of {total}");
            if done >= total {
                eprintln!();
            }
        }
    }
}
