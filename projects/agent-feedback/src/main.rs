use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use agent_feedback::{Error, Selection, Store, default_db_path, export};
use clap::{Parser, Subcommand};

/// Read page feedback saved by the Agent Feedback Chrome extension.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Database file [default: ~/.local/share/agent-feedback/feedback.db]
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print pending note counts per site, tab-separated.
    Sites,
    /// Print notes as JSON without consuming them.
    List {
        /// Origin such as https://example.com; omit for every site.
        #[arg(long)]
        site: Option<String>,
        /// Also print notes already taken.
        #[arg(long)]
        include_consumed: bool,
    },
    /// Print pending notes as JSON, then mark them consumed.
    Take {
        /// Origin such as https://example.com; omit for every site.
        #[arg(long)]
        site: Option<String>,
    },
    /// Print the database path.
    Path,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match pollster::block_on(run(cli)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("agent-feedback: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<(), Error> {
    let path = match cli.db {
        Some(path) => path,
        None => default_db_path()?,
    };
    let mut out = io::stdout().lock();
    match cli.command {
        Command::Path => writeln!(out, "{}", path.display())?,
        Command::Sites => {
            for site in Store::open(&path).await?.sites().await? {
                writeln!(out, "{}\t{}", site.pending, site.site)?;
            }
        }
        Command::List {
            site,
            include_consumed,
        } => {
            let notes = Store::open(&path)
                .await?
                .list(Selection {
                    site: site.as_deref(),
                    include_consumed,
                })
                .await?;
            print_json(&mut out, &export(site.as_deref(), notes))?;
        }
        Command::Take { site } => {
            Store::open(&path)
                .await?
                .take(site.as_deref(), |notes| {
                    print_json(&mut out, &export(site.as_deref(), notes))
                })
                .await?;
        }
    }
    Ok(())
}

fn print_json(out: &mut impl Write, value: &serde_json::Value) -> Result<(), Error> {
    serde_json::to_writer_pretty(&mut *out, value).map_err(io::Error::from)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}
