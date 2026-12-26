//! `kura-cli`: a client of the API for a terminal and for scripts
//! (design/cli.md).

mod album;
mod client;
mod commands;
mod credentials;
mod files;
mod output;
mod retry;
mod upload;
mod watch;

use std::{fmt::Display, num::NonZeroUsize, path::PathBuf, process::ExitCode, time::Duration};

use clap::{CommandFactory, Parser, Subcommand, error::ErrorKind};

use crate::{credentials::ServerUrl, upload::Upload, watch::Notice};

#[derive(Parser)]
#[command(version, about)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Sign in to a server and keep an API key for it
    Login {
        /// The server's address, such as `https://photos.example.com`
        url: String,
        /// Paste an API key created in the web, instead of a user name and password
        #[arg(long)]
        key: bool,
    },
    /// Revoke the key on the server and delete it from this machine
    Logout,
    /// Show the server and who is signed in
    Status,
    /// Upload the photos and videos the server does not have yet
    Upload {
        /// Files, or folders with files
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,
        /// Also read the folders inside each folder
        #[arg(long)]
        recursive: bool,
        /// Add the files to this album too, and create it if there is none
        #[arg(long, value_name = "NAME")]
        album: Option<String>,
        /// Leave out what matches, such as `*.png`, relative to each folder; can be repeated
        #[arg(long, value_name = "GLOB")]
        ignore: Vec<String>,
        /// How many files to upload at once
        #[arg(long, value_name = "N")]
        concurrency: Option<NonZeroUsize>,
        /// Show what would be uploaded, and upload nothing
        #[arg(long)]
        dry_run: bool,
        /// Keep running, and upload what arrives to the folder
        #[arg(long, conflicts_with = "dry_run")]
        watch: bool,
        /// Look at the folder every so many seconds, for a network share, which
        /// does not tell what other machines change
        #[arg(
            long,
            value_name = "SECONDS",
            requires = "watch",
            value_parser = clap::value_parser!(u64).range(5..=86400)
        )]
        poll: Option<u64>,
    },
}

fn main() -> ExitCode {
    let command = Args::parse().command;
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(commands::Error::Runtime)
        .and_then(|runtime| {
            let result = runtime.block_on(run(command));
            // Without waiting for a file that is still being read.
            runtime.shutdown_background();
            result
        });
    match result {
        Ok(code) => code,
        Err(error) => {
            output::error(&error);
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Command) -> Result<ExitCode, commands::Error> {
    match command {
        Command::Login { url, key } => {
            // Not through clap, which would repeat a password written in the URL.
            let url: ServerUrl = url.parse().unwrap_or_else(|error| wrong_usage(error));
            if key {
                commands::login_with_key(url).await?;
            } else {
                commands::login(url).await?;
            }
        }
        Command::Logout => commands::logout().await?,
        Command::Status => commands::status().await?,
        Command::Upload {
            paths,
            recursive,
            album,
            ignore,
            concurrency,
            dry_run,
            watch,
            poll,
        } => {
            let ignore = files::ignoring(&ignore).unwrap_or_else(|error| wrong_usage(error));
            if watch && paths.len() != 1 {
                wrong_usage("--watch takes a single folder");
            }
            let upload = Upload {
                paths,
                recursive,
                album,
                ignore,
                concurrency,
                dry_run,
                watch: watch.then(|| match poll {
                    Some(seconds) => Notice::Poll(Duration::from_secs(seconds)),
                    None => Notice::Events,
                }),
            };
            return upload.run().await;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn wrong_usage(error: impl Display) -> ! {
    Args::command()
        .error(ErrorKind::ValueValidation, error)
        .exit()
}
