//! Hidden `helper`: serves the helper protocol on stdio for scripts run outside `run`.
//!
//! The generated bridge spawns this command (found through `MCP_EXECUTION_CLI` or `PATH`)
//! when no runner channel exists. It runs until stdin reaches end of file or a termination
//! signal arrives, then closes its session pool, giving the servers a moment to exit on their
//! own. The bridge sends SIGTERM on every normal exit, so a signal closes the sessions like end
//! of input does instead of killing the servers.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use futures_util::FutureExt as _;
use mcp_execution_core::cli::ExitCode;
use mcp_execution_introspector::CallTimeout;
use tokio::sync::oneshot;

use super::common::refuse_inside_run;
use crate::runtime::helper::{CallHooks, DEFAULT_CALL_TIMEOUT, serve};
use crate::runtime::pool::SessionPool;
use crate::runtime::signal::{Termination, Watch};

/// How long the servers get to exit once their input is closed, all together.
const EXIT_GRACE: Duration = Duration::from_secs(1);

/// Longest wait for the sessions to close after a signal; what is left then is killed.
const SHUTDOWN_BOUND: Duration = Duration::from_secs(5);

/// Serves the helper protocol on stdin and stdout until stdin closes or a signal arrives.
///
/// # Errors
///
/// Returns an error when started inside `mcp-execution-cli run` (invalid input), or when the
/// hello is missing, late, malformed or of another protocol version.
pub async fn run() -> Result<ExitCode> {
    refuse_inside_run()?;
    let Watch { signalled, overdue } = Termination::install()
        .watch(SHUTDOWN_BOUND)
        .context("cannot watch for termination signals")?;
    let pool = Arc::new(SessionPool::new(CallTimeout::new(DEFAULT_CALL_TIMEOUT)?));
    let (stop, stopped) = oneshot::channel::<()>();
    let serving = async {
        let served = serve(
            tokio::io::stdin(),
            tokio::io::stdout(),
            Arc::clone(&pool),
            Arc::new(CallHooks::default()),
            None,
            stopped.map(drop),
        )
        .await;
        pool.close_with_exit_grace(EXIT_GRACE).await;
        served.map(|()| ExitCode::SUCCESS)
    };
    tokio::pin!(serving);
    tokio::select! {
        served = &mut serving => served,
        Ok(signal) = signalled => {
            // Resolves the stop future of `serve`.
            drop(stop);
            tokio::select! {
                _ = serving => {}
                _ = overdue => {}
            }
            Ok(signal.exit_code())
        }
    }
}
