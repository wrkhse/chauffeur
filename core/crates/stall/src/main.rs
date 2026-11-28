//! The Chauffeur stall binary.
//!
//! It authenticates to barn with the single-use handshake, loads one plugin
//! into a sandbox whose `judge` capability is Chauffeur's in-process judgment
//! contract, and serves barn's framed requests through barn-luau-stall. The
//! binary is named `chauffeur-stall`; it never shadows barn's own
//! `barn-luau-stall` runtime.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::{self, Formatter};
use std::io::{self, BufReader};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use barn_luau::{Capabilities, EngineError, Limits, Sandbox};
use barn_luau_stall::bridge::real_clock;
use barn_luau_stall::capabilities_for;
use barn_luau_stall::control::ControlBridge;
use barn_luau_stall::serve::{ServeError, serve, trace};
use barn_stall::client::{ClientError, from_env};
use chauffeur_stall::register_judge;
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream as AsyncUnixStream;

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
    /// The plugin manifest could not be read or was malformed.
    Manifest(EngineError),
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
            Self::Manifest(error) => {
                write!(formatter, "reading the plugin manifest failed: {error}")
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
            Self::Limits(error) | Self::Manifest(error) | Self::Sandbox(error) => {
                Some(error)
            }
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

/// The needs array of a manifest, or a named error when it is absent.
fn manifest_needs(manifest: &Value) -> Result<&Value, MainError> {
    manifest.get("needs").ok_or_else(|| {
        MainError::Manifest(EngineError::InvalidResult(
            "manifest has no needs array".to_owned(),
        ))
    })
}

/// Keep only barn's manifest failure reason when mapping the helper error.
fn manifest_error(error: barn_luau_stall::MainError) -> MainError {
    match error {
        barn_luau_stall::MainError::Manifest(cause) => MainError::Manifest(cause),
        other => MainError::Manifest(EngineError::InvalidResult(other.to_string())),
    }
}

/// The arguments `main` starts from.
///
/// Under `cfg(test)` a program name and a relative folder are injected, so
/// `folder_from_args` fails before `from_env` can read the host environment.
#[cfg(test)]
fn startup_args() -> impl Iterator<Item = OsString> {
    [
        OsString::from("chauffeur-stall"),
        OsString::from("relative/plugin"),
    ]
    .into_iter()
}

#[cfg(not(test))]
fn startup_args() -> std::env::ArgsOs {
    std::env::args_os()
}

/// Feed a handshake reader into a fresh socket so bytes it buffered past
/// the `stall.start` reply still reach `serve`.
fn bridge(
    mut upstream: AsyncUnixStream,
    buffered: Vec<u8>,
) -> Result<AsyncUnixStream, io::Error> {
    let (near, mut far) = AsyncUnixStream::pair()?;
    let (mut far_read, mut far_write) = far.split();
    let (mut up_read, mut up_write) = upstream.split();

    let _ = tokio::spawn(async move {
        let _ = far_write.write_all(&buffered).await;
        let _ = tokio::io::copy(&mut up_read, &mut far_write).await;
    });
    let _ = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut far_read, &mut up_write).await;
    });

    Ok(near)
}

/// Load the plugin from `folder` and serve frames on an authenticated stream.
///
/// This is the shipped wiring the framed test drives, so a dropped `judge`
/// registration or a lost handshake byte fails that proof.
///
/// # Errors
///
/// Returns a named startup or serving failure.
pub(crate) async fn serve_plugin(
    folder: &Path,
    reader: BufReader<UnixStream>,
) -> Result<(), MainError> {
    let buffered = reader.buffer().to_vec();
    let socket = reader.into_inner();
    socket.set_nonblocking(true).map_err(MainError::Socket)?;
    let upstream = AsyncUnixStream::from_std(socket).map_err(MainError::Socket)?;
    let stream = bridge(upstream, buffered).map_err(MainError::Socket)?;

    let limits =
        Limits::new(MEMORY_BYTES, CALL_DEADLINE_MS).map_err(MainError::Limits)?;
    let (control, control_rx) = ControlBridge::new();

    // A first sandbox reads the manifest; the serving sandbox gets the
    // capabilities the plugin declared, plus Chauffeur's judge callback.
    let probe = Sandbox::new(folder, limits, Capabilities::default(), real_clock())
        .map_err(MainError::Sandbox)?;
    let manifest = probe.manifest().map_err(MainError::Manifest)?;
    let needs = manifest_needs(&manifest)?;
    let mut capabilities =
        capabilities_for(needs, control).map_err(manifest_error)?;
    register_judge(&mut capabilities);
    let sandbox = Sandbox::new(folder, limits, capabilities, real_clock())
        .map_err(MainError::Sandbox)?;

    trace(|| "chauffeur stall ready".to_owned());

    serve(stream, sandbox, control_rx)
        .await
        .map_err(MainError::Serve)
}

/// Authenticate to barn, then serve the plugin on that connection.
async fn run() -> Result<(), MainError> {
    let folder = folder_from_args(startup_args())?;

    // `from_env` reads BARN_SOCKET and BARN_TOKEN; no jobs are declared.
    let (reader, _) = from_env(BTreeMap::new()).map_err(MainError::Client)?;

    serve_plugin(&folder, reader).await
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
    use serde_json::json;

    use super::{
        CALL_DEADLINE_MS, MEMORY_BYTES, MainError, folder_from_args, manifest_needs,
    };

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
            [OsString::from("chauffeur-stall"), relative.clone().into()].into_iter(),
        ) {
            Err(MainError::RelativeFolder(folder)) => assert_eq!(folder, relative),
            other => panic!("expected a relative-folder error, got {other:?}"),
        }
    }

    #[test]
    fn folder_from_args_returns_the_exact_absolute_folder() {
        let absolute = PathBuf::from("/plugins/demo");

        let folder = folder_from_args(
            [OsString::from("chauffeur-stall"), absolute.clone().into()].into_iter(),
        )
        .expect("an absolute folder is accepted");

        assert_eq!(folder, absolute);
    }

    #[test]
    fn main_reports_a_startup_failure() {
        // The injected relative folder fails before `from_env` is called,
        // so this never reads the host's arguments or environment.
        // A stubbed `main` or `run` returning `Ok(())` fails the match.
        match super::main().unwrap_err() {
            MainError::RelativeFolder(folder) => {
                assert_eq!(folder, PathBuf::from("relative/plugin"));
            }
            other => panic!("expected a relative-folder error, got {other:?}"),
        }
    }

    #[test]
    fn manifest_needs_names_a_missing_array() {
        match manifest_needs(&json!({})) {
            Err(MainError::Manifest(EngineError::InvalidResult(reason))) => {
                assert_eq!(reason, "manifest has no needs array");
            }
            other => panic!("expected a manifest error, got {other:?}"),
        }
    }
}
