//! The Chauffeur stall binary.
//!
//! It authenticates to barn with the single-use handshake, loads one plugin
//! into a sandbox whose `judge` capability is Chauffeur's in-process judgment
//! contract, and serves barn's framed requests through barn-luau-stall. The
//! binary is named `chauffeur-stall`; it never shadows barn's own
//! `barn-luau-stall` runtime.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;

use barn_luau_stall::serve::ServeError;
use barn_stall::client::{from_env, into_parts};
use chauffeur_stall::{MainError, serve_plugin};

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

/// Authenticate to barn with the single-use handshake, then serve the plugin.
async fn run() -> Result<(), MainError> {
    let folder = folder_from_args(startup_args())?;

    // Barn's handshake reader may have buffered bytes past the reply. Hand
    // them to serve with the socket so no pipelined frame is lost.
    let (reader, _) = from_env(BTreeMap::new()).map_err(MainError::Client)?;
    let (socket, pending) = into_parts(reader);
    socket.set_nonblocking(true).map_err(MainError::Socket)?;
    let stream =
        tokio::net::UnixStream::from_std(socket).map_err(MainError::Socket)?;

    serve_plugin(&folder, stream, pending).await
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), MainError> {
    match run().await {
        // A peer closing after the last frame is a clean end of service.
        Err(MainError::Serve(ServeError::Closed)) => Ok(()),
        other => other,
    }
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
    use chauffeur_stall::{CALL_DEADLINE_MS, MEMORY_BYTES};

    use super::{MainError, folder_from_args};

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
            MainError::Manifest(EngineError::Script("bad manifest".into()))
                .to_string(),
            "reading the plugin manifest failed: bad manifest"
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
            MainError::Manifest(EngineError::Script("bad manifest".into()))
                .source()
                .expect("a manifest failure carries its source")
                .to_string(),
            "bad manifest"
        );
        assert_eq!(
            MainError::Sandbox(EngineError::Script("bad plugin".into()))
                .source()
                .expect("a sandbox failure carries its source")
                .to_string(),
            "bad plugin"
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
}
