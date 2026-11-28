//! Command-line arguments: `api [--config <path>] [healthcheck | reset-owner-password]`.

use std::path::PathBuf;

/// Where `kura.toml` is read from unless `--config` says otherwise.
pub const DEFAULT_CONFIG: &str = "/etc/kura/kura.toml";

/// What the binary was asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Serve the API (no subcommand).
    Serve,
    /// Call this instance's `/health` and exit 0 on `200`, 1 otherwise: the
    /// container healthcheck, since distroless has no shell or `curl`.
    Healthcheck,
    /// Read a new owner password from standard input, set it and revoke every
    /// session and API key of the owner: the recovery for a forgotten password.
    ResetOwnerPassword,
}

/// Parsed command-line arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub config: PathBuf,
    pub command: Command,
}

/// Usage text for argument errors.
pub const USAGE: &str = "usage: api [--config <path>] [healthcheck | reset-owner-password]";

impl Args {
    /// Parses the arguments after the program name.
    ///
    /// # Errors
    ///
    /// A message naming the unknown or incomplete argument.
    pub fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut config = None;
        let mut command = None;
        let mut arguments = arguments.into_iter();
        while let Some(argument) = arguments.next() {
            if argument == "--config" {
                let path = arguments
                    .next()
                    .ok_or_else(|| "--config needs a path".to_owned())?;
                config = Some(PathBuf::from(path));
            } else if let Some(path) = argument.strip_prefix("--config=") {
                config = Some(PathBuf::from(path));
            } else if argument == "healthcheck" && command.is_none() {
                command = Some(Command::Healthcheck);
            } else if argument == "reset-owner-password" && command.is_none() {
                command = Some(Command::ResetOwnerPassword);
            } else {
                return Err(format!("unexpected argument {argument:?}"));
            }
        }
        Ok(Self {
            config: config.unwrap_or_else(|| PathBuf::from(DEFAULT_CONFIG)),
            command: command.unwrap_or(Command::Serve),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> Result<Args, String> {
        Args::parse(arguments.iter().map(|a| (*a).to_owned()))
    }

    #[test]
    fn defaults_to_serving_with_the_default_config() {
        let args = parse(&[]).expect("valid");
        assert_eq!(args.config, PathBuf::from(DEFAULT_CONFIG));
        assert_eq!(args.command, Command::Serve);
    }

    #[test]
    fn takes_a_config_path_in_both_forms_and_a_subcommand() {
        let args = parse(&["--config", "/tmp/k.toml", "healthcheck"]).expect("valid");
        assert_eq!(args.config, PathBuf::from("/tmp/k.toml"));
        assert_eq!(args.command, Command::Healthcheck);
        let args = parse(&["healthcheck", "--config=dev.toml"]).expect("valid");
        assert_eq!(args.config, PathBuf::from("dev.toml"));
        let args = parse(&["reset-owner-password"]).expect("valid");
        assert_eq!(args.command, Command::ResetOwnerPassword);
    }

    #[test]
    fn refuses_unknown_or_incomplete_arguments() {
        for arguments in [
            &["--config"][..],
            &["serve"],
            &["-c", "x"],
            &["healthcheck", "healthcheck"],
            &["healthcheck", "reset-owner-password"],
        ] {
            assert!(parse(arguments).is_err(), "{arguments:?}");
        }
    }
}
