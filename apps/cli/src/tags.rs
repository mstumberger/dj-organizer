use anyhow::Context;
use clap::Subcommand;
use dj_organizer_analysis as analysis;
use dj_organizer_core::{MasterLayout, rusqlite::Connection};
use dj_organizer_dedupe::Session;
use dj_organizer_export::names::printable;
use dj_organizer_tags as tags;

#[derive(Subcommand)]
pub enum Command {
    /// Show all tags with their number of tracks.
    List,
    /// Look for tags in the genres of the files and the names of their folders.
    Suggest,
    /// Take a suggested tag for all tracks it is suggested for.
    Accept {
        tag: String,
    },
    /// Do not take it, and do not suggest it for these tracks again.
    Refuse {
        tag: String,
    },
    /// Give a tag to tracks; makes the tag when it is new.
    Add {
        tag: String,
        /// Ids, paths, or parts of names.
        #[arg(required = true)]
        tracks: Vec<String>,
    },
    /// Take a tag off tracks.
    Remove {
        tag: String,
        #[arg(required = true)]
        tracks: Vec<String>,
    },
    Rename {
        tag: String,
        name: String,
    },
    /// Give every track of one tag another tag instead.
    Merge {
        from: String,
        into: String,
    },
    /// Take a tag off all tracks and forget it.
    Delete {
        tag: String,
    },
}

pub fn run(layout: &MasterLayout, command: Command) -> anyhow::Result<()> {
    execute(layout, command).map_err(|e| anyhow::anyhow!(printable(&format!("{e:#}"))))
}

fn execute(layout: &MasterLayout, command: Command) -> anyhow::Result<()> {
    let s = Session::open(layout)?;
    let tx = s.lib.conn().unchecked_transaction()?;
    if let Command::Suggest = command {
        // Has a transaction of its own.
        drop(tx);
        let open = tags::suggest(s.lib.conn(), &s.layout)?;
        println!("{open} suggestions are open");
        return show(s.lib.conn());
    }
    change(&tx, command)?;
    tx.commit()?;
    show(s.lib.conn())
}

fn change(conn: &Connection, command: Command) -> anyhow::Result<()> {
    let id =
        |name: &str| tags::find(conn, name)?.with_context(|| format!("there is no tag {name}"));
    let files = |specs: &[String]| -> anyhow::Result<Vec<i64>> {
        specs
            .iter()
            .map(|t| Ok(analysis::resolve(conn, t)?.id))
            .collect()
    };
    match command {
        Command::List | Command::Suggest => {}
        Command::Accept { tag } => {
            tags::accept(conn, id(&tag)?, None)?;
        }
        Command::Refuse { tag } => {
            tags::refuse(conn, id(&tag)?, None)?;
        }
        Command::Add { tag, tracks } => {
            let tag = match tags::find(conn, &tag)? {
                Some(id) => id,
                None => tags::create(conn, &tag)?,
            };
            tags::set(conn, &files(&tracks)?, tag, true)?;
        }
        Command::Remove { tag, tracks } => tags::set(conn, &files(&tracks)?, id(&tag)?, false)?,
        Command::Rename { tag, name } => tags::rename(conn, id(&tag)?, &name)?,
        Command::Merge { from, into } => tags::merge(conn, id(&from)?, id(&into)?)?,
        Command::Delete { tag } => tags::delete(conn, id(&tag)?)?,
    }
    Ok(())
}

fn show(conn: &Connection) -> anyhow::Result<()> {
    for t in tags::list(conn)? {
        let open = match t.suggested {
            0 => String::new(),
            n => format!(", suggested for {n}"),
        };
        println!("{:>6}  {}{open}", t.tracks, printable(&t.name));
    }
    Ok(())
}
