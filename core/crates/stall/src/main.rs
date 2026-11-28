//! The Chauffeur stall binary, installed beside barn as `barn-luau-stall`.
//!
//! It authenticates to barn with the single-use handshake, loads one plugin
//! into a sandbox whose `judge` capability is Chauffeur's in-process judgment
//! contract, and serves barn's framed requests through barn-luau-stall.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::{self, Formatter};
use std::io;
use std::path::PathBuf;

use barn_luau::{Capabilities, EngineError, Limits, Sandbox};
use barn_luau_stall::bridge::real_clock;
use barn_luau_stall::control::ControlBridge;
use barn_luau_stall::serve::{ServeError, serve, trace};
use barn_stall::client::{ClientError, from_env};
use chauffeur_stall::register_judge;

const MEMORY_BYTES: usize = 16 * 1024 * 1024;
const CALL_DEADLINE_MS: u64 = barn_stall::DRAIN_DEADLINE_MS;

/// Why the stall could not start or finish serving.
#[derive(Debug)]
enum MainError {
    /// No plugin folder was supplied.
    MissingFolder,
    /// The plugin folder was not an absolute path.
    RelativeFolder(PathBuf),
    /// The stall could not authenticate to barn.
    Client(ClientError),
    /// The socket could not be handed to the async runtime.
    Socket(io::Error),
    /// The engine limits were invalid.
    Limits(EngineError),
    /// The plugin could not be loaded into a sandbox.
    Sandbox(EngineError),
    /// The frame exchange failed.
    Serve(ServeError),
}

impl fmt::Display for MainError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingFolder => {
                formatter.write_str("no plugin folder was supplied")
            }
            Self::RelativeFolder(folder) => {
                write!(
                    formatter,
                    "plugin folder is not absolute: {}",
                    folder.display()
                )
            }
            Self::Client(error) => write!(formatter, "stall start failed: {error}"),
            Self::Socket(error) => {
                write!(formatter, "preparing the socket failed: {error}")
            }
            Self::Limits(error) => {
                write!(formatter, "invalid engine limits: {error}")
            }
            Self::Sandbox(error) => {
                write!(formatter, "loading the plugin failed: {error}")
            }
            Self::Serve(error) => {
                write!(formatter, "serving frames failed: {error}")
            }
        }
    }
}

impl std::error::Error for MainError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Client(error) => Some(error),
            Self::Socket(error) => Some(error),
            Self::Limits(error) | Self::Sandbox(error) => Some(error),
            Self::Serve(error) => Some(error),
            Self::MissingFolder | Self::RelativeFolder(_) => None,
        }
    }
}

/// Resolve the plugin folder from process arguments, program name first.
fn folder_from_args(
    mut args: impl Iterator<Item = OsString>,
) -> Result<PathBuf, MainError> {
    let folder = args
        .nth(1)
        .map(PathBuf::from)
        .ok_or(MainError::MissingFolder)?;
    if !folder.is_absolute() {
        return Err(MainError::RelativeFolder(folder));
    }

    Ok(folder)
}

/// Authenticate to barn, load the plugin and serve its framed requests.
async fn run() -> Result<(), MainError> {
    let folder = folder_from_args(std::env::args_os())?;

    // `from_env` reads BARN_SOCKET and BARN_TOKEN; no jobs are declared.
    let declared_jobs = BTreeMap::new();
    let (stream, _) = from_env(declared_jobs).map_err(MainError::Client)?;
    let socket = stream.into_inner();
    socket.set_nonblocking(true).map_err(MainError::Socket)?;
    let stream =
        tokio::net::UnixStream::from_std(socket).map_err(MainError::Socket)?;

    let limits =
        Limits::new(MEMORY_BYTES, CALL_DEADLINE_MS).map_err(MainError::Limits)?;
    let mut capabilities = Capabilities::default();
    register_judge(&mut capabilities);
    let sandbox = Sandbox::new(&folder, limits, capabilities, real_clock())
        .map_err(MainError::Sandbox)?;

    // The plugin declares no control needs, so no control call can reach
    // the host; the receiver still lets the serve loop drain that channel.
    let (_bridge, control_rx) = ControlBridge::new();

    trace(|| "chauffeur stall ready".to_owned());

    serve(stream, sandbox, control_rx)
        .await
        .map_err(MainError::Serve)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), MainError> {
    run().await
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;
    use std::ffi::OsString;
    use std::io;
    use std::path::PathBuf;

    use barn_luau::EngineError;
    use barn_luau_stall::serve::ServeError;
    use barn_stall::client::ClientError;

    use super::{CALL_DEADLINE_MS, MEMORY_BYTES, MainError, folder_from_args, main};

    #[test]
    fn memory_budget_is_sixteen_mib() {
        assert_eq!(MEMORY_BYTES, 16_777_216usize);
    }

    #[test]
    fn call_deadline_matches_the_drain_budget() {
        assert_eq!(CALL_DEADLINE_MS, 500u64);
    }

    #[test]
    fn display_names_the_startup_failures() {
        assert_eq!(
            MainError::MissingFolder.to_string(),
            "no plugin folder was supplied"
        );
        assert_eq!(
            MainError::RelativeFolder(PathBuf::from("relative/plugin")).to_string(),
            "plugin folder is not absolute: relative/plugin"
        );
    }

    #[test]
    fn display_wraps_the_underlying_errors() {
        assert_eq!(
            MainError::Client(ClientError::MissingSocket).to_string(),
            "stall start failed: BARN_SOCKET is not set"
        );
        assert_eq!(
            MainError::Socket(io::Error::other("boom")).to_string(),
            "preparing the socket failed: boom"
        );
        assert_eq!(
            MainError::Limits(EngineError::Script("bad limits".into())).to_string(),
            "invalid engine limits: bad limits"
        );
        assert_eq!(
            MainError::Sandbox(EngineError::Script("bad plugin".into())).to_string(),
            "loading the plugin failed: bad plugin"
        );
        assert_eq!(
            MainError::Serve(ServeError::Oversize).to_string(),
            "serving frames failed: a request line exceeded MAX_LINE_BYTES"
        );
    }

    #[test]
    fn source_reports_the_underlying_errors() {
        assert!(MainError::MissingFolder.source().is_none());
        assert_eq!(
            MainError::Client(ClientError::MissingSocket)
                .source()
                .expect("a client failure carries its source")
                .to_string(),
            "BARN_SOCKET is not set"
        );
        assert_eq!(
            MainError::Socket(io::Error::other("boom"))
                .source()
                .expect("a socket failure carries its source")
                .to_string(),
            "boom"
        );
        assert_eq!(
            MainError::Limits(EngineError::Script("bad limits".into()))
                .source()
                .expect("a limits failure carries its source")
                .to_string(),
            "bad limits"
        );
        assert_eq!(
            MainError::Serve(ServeError::Oversize)
                .source()
                .expect("a serve failure carries its source")
                .to_string(),
            "a request line exceeded MAX_LINE_BYTES"
        );
    }

    #[test]
    fn folder_from_args_reports_a_missing_argument() {
        assert!(matches!(
            folder_from_args(std::iter::empty()),
            Err(MainError::MissingFolder)
        ));
    }

    #[test]
    fn folder_from_args_reports_a_relative_folder_with_its_path() {
        let relative = PathBuf::from("relative/plugin");

        match folder_from_args(
            [OsString::from("barn-luau-stall"), relative.clone().into()].into_iter(),
        ) {
            Err(MainError::RelativeFolder(folder)) => assert_eq!(folder, relative),
            other => panic!("expected a relative-folder error, got {other:?}"),
        }
    }

    #[test]
    fn folder_from_args_returns_the_exact_absolute_folder() {
        let absolute = PathBuf::from("/plugins/demo");

        let folder = folder_from_args(
            [OsString::from("barn-luau-stall"), absolute.clone().into()].into_iter(),
        )
        .expect("an absolute folder is accepted");

        assert_eq!(folder, absolute);
    }

    // CI only: with no plugin folder or handshake in a test process, success
    // can only come from a mutant that replaces the whole body of `main`.
    #[test]
    fn main_never_reports_success_in_ci() {
        if std::env::var_os("CI").is_none() {
            return;
        }

        assert!(!matches!(main(), Ok(())));
    }
}
