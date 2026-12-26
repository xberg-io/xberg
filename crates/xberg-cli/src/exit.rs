//! Exit codes of the `xberg` binary. 0 is success.

use std::fmt;

use anyhow::Result;
use xberg::XbergError;

/// Why the command failed, as the process exit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliExit {
    /// Extraction or any other failure without a code of its own.
    Failure = 1,
    /// Invalid command line. clap exits with the same code.
    Usage = 2,
    /// A batch in which some inputs failed and at least one result was produced.
    PartialBatch = 3,
    /// A runtime dependency or model is missing.
    MissingDependency = 4,
    /// A config file, inline config or environment variable is invalid.
    InvalidConfig = 5,
}

/// An error that carries its exit code. It reads as the error it wraps.
#[derive(Debug)]
pub struct CliError {
    code: CliExit,
    source: anyhow::Error,
}

impl CliError {
    pub fn tagged(code: CliExit, source: anyhow::Error) -> anyhow::Error {
        anyhow::Error::new(Self { code, source })
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.source)
    }
}

impl std::error::Error for CliError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        // The first link of the chain is the error `Display` already prints.
        self.source.chain().nth(1)
    }
}

/// Give the error of a result its exit code.
pub trait ExitWith<T> {
    fn exit_with(self, code: CliExit) -> Result<T>;
}

impl<T, E: Into<anyhow::Error>> ExitWith<T> for std::result::Result<T, E> {
    fn exit_with(self, code: CliExit) -> Result<T> {
        self.map_err(|error| CliError::tagged(code, error.into()))
    }
}

/// The exit code of a failed command: the one the error was given, else the one of a missing
/// dependency anywhere in its chain, else [`CliExit::Failure`].
pub fn exit_code(error: &anyhow::Error) -> CliExit {
    if let Some(tagged) = error.downcast_ref::<CliError>() {
        return tagged.code;
    }
    let is_missing = |error: &XbergError| matches!(error, XbergError::MissingDependency(_));
    // `downcast_ref` sees through context layers, the chain sees through error sources.
    if error.downcast_ref::<XbergError>().is_some_and(is_missing)
        || error
            .chain()
            .any(|cause| cause.downcast_ref::<XbergError>().is_some_and(is_missing))
    {
        return CliExit::MissingDependency;
    }
    CliExit::Failure
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, anyhow};

    use super::*;

    fn missing() -> XbergError {
        XbergError::MissingDependency("tesseract".to_string())
    }

    #[test]
    fn should_exit_4_for_a_missing_dependency_behind_context_or_a_source() {
        let plain = anyhow::Error::new(missing());
        let with_context = Err::<(), _>(missing()).context("Failed to extract").unwrap_err();
        let as_source = anyhow::Error::new(XbergError::AsyncRuntime {
            message: "startup warm-up failed".to_string(),
            source: Some(Box::new(missing())),
        });

        for error in [plain, with_context, as_source] {
            assert_eq!(exit_code(&error), CliExit::MissingDependency, "{error:?}");
        }
    }

    #[test]
    fn should_prefer_the_given_code_and_default_to_failure() {
        let tagged = Err::<(), _>(missing())
            .exit_with(CliExit::InvalidConfig)
            .context("Failed to load")
            .unwrap_err();

        assert_eq!(exit_code(&tagged), CliExit::InvalidConfig);
        assert_eq!(exit_code(&anyhow!("corrupt file")), CliExit::Failure);
    }

    #[test]
    fn should_print_a_tagged_error_like_the_error_it_wraps() {
        let inner = || anyhow!("cause").context("headline");

        let tagged = CliError::tagged(CliExit::Usage, inner());

        assert_eq!(format!("{tagged:#}"), "headline: cause");
        assert_eq!(tagged.to_string(), "headline");
    }
}
