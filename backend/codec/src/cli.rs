//! Command-line arguments: `codec [--config <path>]`, and the
//! `codec decode <format> <max_image_pixels> <path>` that `codec` runs for
//! each job.

use std::{ffi::OsString, path::PathBuf};

use common::{config::DEFAULT_PATH, metadata::Format};

/// What the binary was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Claim and process jobs (no subcommand).
    Work { config: PathBuf },
    /// Process one original and write the result to standard output.
    Decode {
        format: Format,
        /// The job's `max_image_pixels`.
        max_image_pixels: u64,
        path: PathBuf,
    },
}

/// Usage text for argument errors.
pub const USAGE: &str = "usage: codec [--config <path>]";

impl Command {
    /// Parses the arguments after the program name.
    ///
    /// # Errors
    ///
    /// A message naming the unknown or incomplete argument.
    pub fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Self, String> {
        let mut arguments = arguments.into_iter();
        let mut config = None;
        while let Some(argument) = arguments.next() {
            if argument == "decode" && config.is_none() {
                return Self::parse_decode(arguments);
            }
            if argument == "--config" {
                let path = arguments.next().ok_or("--config needs a path")?;
                config = Some(PathBuf::from(path));
            } else if let Some(path) = argument.to_str().and_then(|a| a.strip_prefix("--config=")) {
                config = Some(PathBuf::from(path));
            } else {
                return Err(format!("unexpected argument {}", argument.display()));
            }
        }
        Ok(Self::Work {
            config: config.unwrap_or_else(|| PathBuf::from(DEFAULT_PATH)),
        })
    }

    fn parse_decode(mut arguments: impl Iterator<Item = OsString>) -> Result<Self, String> {
        let format = arguments.next().ok_or("decode needs a format")?;
        let format = format
            .to_str()
            .and_then(Format::from_name)
            .ok_or_else(|| format!("unknown format {}", format.display()))?;
        let max_image_pixels = arguments.next().ok_or("decode needs max_image_pixels")?;
        let max_image_pixels = max_image_pixels
            .to_str()
            .and_then(|pixels| pixels.parse().ok())
            .ok_or_else(|| format!("invalid max_image_pixels {}", max_image_pixels.display()))?;
        let path = arguments.next().ok_or("decode needs a path")?;
        match arguments.next() {
            None => Ok(Self::Decode {
                format,
                max_image_pixels,
                path: PathBuf::from(path),
            }),
            Some(argument) => Err(format!("unexpected argument {}", argument.display())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> Result<Command, String> {
        Command::parse(arguments.iter().map(OsString::from))
    }

    #[test]
    fn works_with_the_default_config_or_the_one_given() {
        for (arguments, config) in [
            (&[][..], DEFAULT_PATH),
            (&["--config", "/tmp/k.toml"], "/tmp/k.toml"),
            (&["--config=dev.toml"], "dev.toml"),
        ] {
            assert_eq!(
                parse(arguments),
                Ok(Command::Work {
                    config: config.into()
                })
            );
        }
    }

    #[test]
    fn decodes_one_file() {
        assert_eq!(
            parse(&["decode", "webp", "200000000", "/data/library/a.webp"]),
            Ok(Command::Decode {
                format: Format::Webp,
                max_image_pixels: 200_000_000,
                path: "/data/library/a.webp".into(),
            })
        );
    }

    #[test]
    fn refuses_unknown_or_incomplete_arguments() {
        for arguments in [
            &["--config"][..],
            &["work"],
            &["decode"],
            &["decode", "svg", "1", "a"],
            &["decode", "jpeg"],
            &["decode", "jpeg", "1"],
            &["decode", "jpeg", "a"],
            &["decode", "jpeg", "-1", "a"],
            &["decode", "jpeg", "a", "b"],
            &["decode", "jpeg", "1", "a", "b"],
            &["--config=a", "decode", "jpeg", "1", "a"],
        ] {
            assert!(parse(arguments).is_err(), "{arguments:?}");
        }
    }
}
