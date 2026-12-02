//! TealTeam server binary.
//!
//! The only crate that knows about HTTP. Everything it serves comes from
//! `tt-model` (domain), `tt-templates` (rendering), and a `Repo` implementation
//! (storage) -- so that when handlers move into a service worker later, the
//! pieces they depend on come along and this crate stays behind.
//!
//! Startup is deliberately fault-tolerant. See [`startup::run`].

mod accounts;
mod admin;
mod assets;
mod assignments;
mod auth;
mod backups;
mod coach;
mod compare;
mod config;
mod dev;
mod errors;
mod events;
mod graph;
mod handlers;
mod home;
mod notes;
mod picklist;
mod ranking;
mod review;
mod saved;
mod scouting;
mod shell;
mod standings;
mod startup;
mod sync;
mod teams;
mod tls;
mod upstream;

use std::path::PathBuf;
use std::process::ExitCode;
use tracing::error;

const USAGE: &str = "\
usage: tt-web [command]

commands:
  serve       run the server (the default)
  bulk-load   pull the full FIRST and TBA snapshot into the database, print
              per-event counts, and exit. Run it at the shop before an event.
  backup [folder]
              snapshot the database into folder (default BACKUP_COPY_TO), then
              restore the copy to check it. Between match blocks, onto a USB
              stick. Safe while the server is running.
  check-backup [file]
              restore file (default: the newest timed backup) into a fresh
              database and say what is in it. The restore test.
  check-season [file]
              read a season file (default: the one built into this program,
              crates/tt-model/seasons/season.json) and say in plain words what
              form it makes, or what is wrong with it. Changes nothing.
  dev [--fresh] [--check] [--port N] [--listen IP]
              a throwaway server on fake data in ./dev-data: every role, two
              teams, a schedule, and the access rules checked first. --fresh
              wipes the data, --check only seeds and checks. --listen 0.0.0.0 is for
              the Docker practice server only. docs/dev/DEV_ENVIRONMENT.md
  help        show this message

Configuration comes from the environment and .env files; see .env.example.";

/// What the binary was asked to do.
///
/// Hand-parsed rather than pulling in an argument parser, for the same reason
/// config.rs hand-rolls `.env`: two words do not justify a dependency in the
/// one binary that has to work on event day.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Serve,
    BulkLoad,
    Backup(Option<PathBuf>),
    CheckBackup(Option<PathBuf>),
    CheckSeason(Option<PathBuf>),
    Dev(dev::Options),
    Help,
}

impl Command {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let command = match args.next().as_deref() {
            None | Some("serve") => Self::Serve,
            Some("bulk-load") => Self::BulkLoad,
            Some("backup") => Self::Backup(args.next().map(PathBuf::from)),
            Some("check-backup") => Self::CheckBackup(args.next().map(PathBuf::from)),
            Some("check-season") => Self::CheckSeason(args.next().map(PathBuf::from)),
            Some("dev") => return dev::Options::parse(args).map(Self::Dev),
            Some("help" | "-h" | "--help") => Self::Help,
            Some(other) => return Err(format!("unknown command {other:?}")),
        };
        match args.next() {
            None => Ok(command),
            Some(extra) => Err(format!("unexpected argument {extra:?}")),
        }
    }
}

/// `tt-web check-season [file]`: is this season file usable, and what form
/// does it make? Reads no configuration and touches no database, so it is
/// safe to run anywhere, any time.
fn check_season(file: Option<PathBuf>) -> anyhow::Result<()> {
    use anyhow::Context;
    use tt_model::season::{CURRENT_SEASON_JSON, SeasonSchema};

    let (json, named) = match &file {
        Some(path) => (
            std::fs::read_to_string(path)
                .with_context(|| format!("could not read {}", path.display()))?,
            path.display().to_string(),
        ),
        None => (
            CURRENT_SEASON_JSON.to_string(),
            "the season built into this program".to_string(),
        ),
    };
    let season = SeasonSchema::parse(&json)
        .map_err(|e| anyhow::anyhow!("{named} is not a usable season file: {e}"))?;
    // The same answers the fake-data server makes: if these do not fit, a
    // field's own limits contradict each other.
    for n in 0..25 {
        season
            .validate_payload(&season.sample_payload(n, "a note"))
            .map_err(|e| anyhow::anyhow!("{named}: sample answers do not fit the form: {e}"))?;
    }
    println!("OK: {named} is a usable season file.\n");
    print!("{}", season.describe());
    println!(
        "\nIf that is the form you meant, run ./check.sh next. To try it by hand on\n\
         fake data: cargo run -- dev --fresh"
    );
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let result = match Command::parse(std::env::args().skip(1)) {
        Ok(Command::Serve) => startup::run().await,
        Ok(Command::BulkLoad) => startup::bulk_load().await,
        Ok(Command::Backup(to)) => startup::backup(to).await,
        Ok(Command::CheckBackup(file)) => startup::check_backup(file).await,
        Ok(Command::CheckSeason(file)) => check_season(file),
        Ok(Command::Dev(options)) => dev::run(options).await,
        Ok(Command::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // Errors reaching here are configuration or bind failures -- things no
            // amount of degrading can work around -- or a bulk load that failed.
            error!("fatal: {e:#}");
            eprintln!("fatal: {e:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        Command::parse(args.iter().map(|a| a.to_string()))
    }

    #[test]
    fn no_arguments_serves() {
        // The Pi's autostart runs the bare binary; that must keep meaning "serve".
        assert_eq!(parse(&[]), Ok(Command::Serve));
        assert_eq!(parse(&["serve"]), Ok(Command::Serve));
    }

    #[test]
    fn bulk_load_and_help_are_recognised() {
        assert_eq!(parse(&["bulk-load"]), Ok(Command::BulkLoad));
        for help in ["help", "-h", "--help"] {
            assert_eq!(parse(&[help]), Ok(Command::Help), "{help}");
        }
    }

    #[test]
    fn a_typo_is_an_error_rather_than_a_server() {
        // Starting the server when someone meant bulk-load would look like the
        // load hung.
        assert!(parse(&["bulkload"]).unwrap_err().contains("bulkload"));
        assert!(parse(&["bulk-load", "now"]).unwrap_err().contains("now"));
        assert!(
            parse(&["backup", "/media/usb", "x"])
                .unwrap_err()
                .contains("x")
        );
    }

    #[test]
    fn dev_takes_its_own_flags() {
        assert_eq!(parse(&["dev"]), Ok(Command::Dev(Default::default())));
        assert!(matches!(
            parse(&["dev", "--check", "--fresh"]),
            Ok(Command::Dev(o)) if o.check && o.fresh
        ));
        assert!(matches!(
            parse(&["dev", "--listen", "0.0.0.0"]),
            Ok(Command::Dev(o)) if o.listen.is_some_and(|a| a.is_unspecified())
        ));
        assert!(parse(&["dev", "--serve"]).unwrap_err().contains("--serve"));
    }

    #[test]
    fn backup_commands_take_one_optional_path() {
        assert_eq!(parse(&["backup"]), Ok(Command::Backup(None)));
        assert_eq!(
            parse(&["backup", "/media/usb"]),
            Ok(Command::Backup(Some("/media/usb".into())))
        );
        assert_eq!(parse(&["check-backup"]), Ok(Command::CheckBackup(None)));
    }
}
