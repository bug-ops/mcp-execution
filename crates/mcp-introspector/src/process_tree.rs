//! Spawning a child so that it is stopped together with its descendants.
//!
//! Every stdio MCP server, and every helper process of the CLI's script runner, goes through
//! [`ProcessTree`]. On Unix the live, unreaped group leaders are also kept in a process-wide
//! registry, so that a binary about to exit can stop them all with
//! [`kill_spawned_processes`] even when the task that owns a tree is stuck.

use std::process::ExitStatus;

use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

/// A spawned child that is stopped together with its descendants when the guard is killed or
/// dropped.
///
/// On Unix the child leads its own process group and the whole group gets `SIGKILL`; a signal is
/// only sent while the leader has not been reaped, so a recycled group id is never hit. A group
/// of its own also means the child receives no terminal signal and cannot prompt on the
/// terminal. On Windows the child is assigned to a kill-on-close job object, so dropping the
/// guard ends every process of the job; if the job cannot be set up only the direct child is
/// stopped.
///
/// Not covered: a descendant that leaves the group (`setsid`), and `SIGKILL` of this process.
///
/// Not part of this crate's API.
///
/// # Examples
///
/// ```no_run
/// use mcp_execution_introspector::ProcessTree;
///
/// # async fn example() -> std::io::Result<()> {
/// let mut tree = ProcessTree::spawn(&mut tokio::process::Command::new("true"))?;
/// let status = tree.wait().await?;
/// assert!(status.success());
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct ProcessTree {
    child: Child,
    /// The leader's pid while its group may still be signalled.
    leader: Option<u32>,
    #[cfg(windows)]
    job: Option<win32job::Job>,
}

impl ProcessTree {
    /// Spawns `command` as the leader of a new process group (Unix) or job (Windows) that is
    /// killed on drop.
    ///
    /// Must be called inside a tokio runtime, and `SIGCHLD` must not be ignored: the kernel
    /// would reap the leader at its exit, and its group id could then belong to someone else.
    ///
    /// # Errors
    ///
    /// Returns the spawn error, or an error after [`kill_spawned_processes`] was called.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use mcp_execution_introspector::ProcessTree;
    ///
    /// # fn example() -> std::io::Result<()> {
    /// let _tree = ProcessTree::spawn(&mut tokio::process::Command::new("sleep"))?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn spawn(command: &mut Command) -> std::io::Result<Self> {
        #[cfg(unix)]
        command.process_group(0);
        command.kill_on_drop(true);
        let child = registry::spawn(command)?;
        #[cfg(windows)]
        let job = job_containing(&child);
        Ok(Self {
            leader: child.id(),
            child,
            #[cfg(windows)]
            job,
        })
    }

    /// The leader's pid, or `None` once it was reaped.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(tree: &mcp_execution_introspector::ProcessTree) {
    /// let _pid = tree.id();
    /// # }
    /// ```
    #[must_use]
    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    /// Takes the leader's stdin, if it is piped and not yet taken.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(tree: &mut mcp_execution_introspector::ProcessTree) {
    /// let _stdin = tree.take_stdin();
    /// # }
    /// ```
    pub const fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    /// Takes the leader's stdout, if it is piped and not yet taken.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(tree: &mut mcp_execution_introspector::ProcessTree) {
    /// let _stdout = tree.take_stdout();
    /// # }
    /// ```
    pub const fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    /// Takes the leader's stderr, if it is piped and not yet taken.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(tree: &mut mcp_execution_introspector::ProcessTree) {
    /// let _stderr = tree.take_stderr();
    /// # }
    /// ```
    pub const fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr.take()
    }

    /// Waits for the leader to exit and then stops every process it left behind.
    ///
    /// The unreaped leader keeps the group id reserved, so the group kill cannot hit a recycled
    /// id. Dropping the future reaps nothing: a caller that stops waiting keeps the tree and
    /// can still kill it.
    ///
    /// # Errors
    ///
    /// Returns the error of waiting for the leader.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(tree: &mut mcp_execution_introspector::ProcessTree) -> std::io::Result<()> {
    /// let _status = tree.wait().await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        #[cfg(unix)]
        {
            self.reap(Leftovers::Kill).await
        }
        #[cfg(not(unix))]
        {
            let status = self.child.wait().await?;
            #[cfg(windows)]
            drop(self.job.take());
            self.release();
            Ok(status)
        }
    }

    /// Waits for the leader to exit and leaves what it started running.
    ///
    /// No signal is sent on Unix. On Windows the leftovers end when the guard is dropped, with
    /// its job.
    ///
    /// # Errors
    ///
    /// Returns the error of waiting for the leader.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(tree: &mut mcp_execution_introspector::ProcessTree) -> std::io::Result<()> {
    /// let _status = tree.wait_leader().await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn wait_leader(&mut self) -> std::io::Result<ExitStatus> {
        #[cfg(unix)]
        {
            self.reap(Leftovers::Keep).await
        }
        #[cfg(not(unix))]
        {
            let status = self.child.wait().await?;
            self.release();
            Ok(status)
        }
    }

    /// Stops the whole tree and reaps the leader.
    ///
    /// # Errors
    ///
    /// Returns the error of waiting for the leader.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn example(tree: &mut mcp_execution_introspector::ProcessTree) -> std::io::Result<()> {
    /// let _status = tree.kill_and_wait().await?;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn kill_and_wait(&mut self) -> std::io::Result<ExitStatus> {
        self.kill();
        self.child.wait().await
    }

    /// Stops the child and every process of its group (Unix) or job (Windows) without waiting.
    /// Idempotent.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # fn example(tree: &mut mcp_execution_introspector::ProcessTree) {
    /// tree.kill();
    /// # }
    /// ```
    pub fn kill(&mut self) {
        // Closing the job's only handle ends every process in it.
        #[cfg(windows)]
        drop(self.job.take());
        let Some(leader) = self.leader else {
            return;
        };
        #[cfg(unix)]
        kill_group(leader);
        #[cfg(not(unix))]
        let _ = leader;
        if let Err(error) = self.child.start_kill() {
            tracing::debug!("could not kill the child process: {error}");
        }
        self.release();
    }

    /// Ends the right to signal the group; called before the leader is reaped.
    #[cfg_attr(
        not(unix),
        expect(
            clippy::missing_const_for_fn,
            reason = "not const on Unix, where it locks"
        )
    )]
    fn release(&mut self) {
        if let Some(leader) = self.leader.take() {
            registry::remove(leader);
        }
    }

    #[cfg(unix)]
    async fn reap(&mut self, leftovers: Leftovers) -> std::io::Result<ExitStatus> {
        use rustix::io::Errno;

        let Some(leader) = self.child.id() else {
            return self.child.wait().await;
        };
        match tokio::task::spawn_blocking(move || wait_exited(leader))
            .await
            .map_err(std::io::Error::other)?
        {
            Ok(()) => {
                if leftovers == Leftovers::Kill && self.leader.is_some() {
                    kill_leftovers(leader);
                }
                self.release();
            }
            Err(Errno::CHILD) => self.release(),
            Err(errno) => return Err(errno.into()),
        }
        self.child.wait().await
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Stops every process tree spawned through [`ProcessTree`] and refuses later spawns.
///
/// For a binary about to exit while some task may still own a tree. It never logs, because
/// stderr may be blocked, needs no runtime and is idempotent. On Windows it does nothing:
/// closing the job handles at process exit ends the trees.
///
/// A spawn in flight is waited for at most 200 ms. A child whose `exec` takes longer can
/// outlive the caller's exit; it then only sees its standard input close.
///
/// Not part of this crate's API.
///
/// # Examples
///
/// ```no_run
/// mcp_execution_introspector::kill_spawned_processes();
/// std::process::exit(143);
/// ```
#[cfg_attr(
    not(unix),
    expect(
        clippy::missing_const_for_fn,
        reason = "not const on Unix, where it signals"
    )
)]
pub fn kill_spawned_processes() {
    #[cfg(unix)]
    registry::close();
}

/// What [`ProcessTree`] does with the processes left in the group of an exited leader.
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leftovers {
    Kill,
    Keep,
}

/// The live, unreaped group leaders of this process.
#[cfg(unix)]
mod registry {
    use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
    use std::time::Duration;

    use tokio::process::{Child, Command};

    /// How long [`Registry::close`] waits for spawns in flight to stop their own children.
    pub(super) const SPAWN_WAIT: Duration = Duration::from_millis(200);

    #[derive(Debug)]
    struct Live {
        closed: bool,
        starting: usize,
        leaders: Vec<u32>,
    }

    /// The lock is never held across a spawn, so a slow `exec` cannot keep [`Registry::close`]
    /// from stopping the groups already registered. It is never held across a log call either,
    /// because standard error may be blocked.
    #[derive(Debug)]
    pub(super) struct Registry {
        live: Mutex<Live>,
        /// Signalled when a spawn in flight ends.
        settled: Condvar,
    }

    static REGISTRY: Registry = Registry::new();

    impl Registry {
        pub(super) const fn new() -> Self {
            Self {
                live: Mutex::new(Live {
                    closed: false,
                    starting: 0,
                    leaders: Vec::new(),
                }),
                settled: Condvar::new(),
            }
        }

        fn live(&self) -> MutexGuard<'_, Live> {
            self.live.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Counts a spawn as in flight, unless the registry is closed.
        pub(super) fn begin(&self) -> std::io::Result<Starting<'_>> {
            let mut live = self.live();
            if live.closed {
                return Err(closed());
            }
            live.starting += 1;
            drop(live);
            Ok(Starting(self))
        }

        pub(super) fn remove(&self, leader: u32) {
            self.live()
                .leaders
                .retain(|&registered| registered != leader);
        }

        /// Refuses later spawns, stops the registered groups and waits at most `spawn_wait` for
        /// the spawns in flight.
        pub(super) fn close(&self, spawn_wait: Duration) {
            let mut live = self.live();
            live.closed = true;
            for &leader in &live.leaders {
                let _exited_already = super::signal_group(leader);
            }
            drop(
                self.settled
                    .wait_timeout_while(live, spawn_wait, |live| live.starting > 0)
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
    }

    /// A spawn in flight; it ends when this is dropped, on every path.
    #[derive(Debug)]
    pub(super) struct Starting<'a>(&'a Registry);

    impl Starting<'_> {
        /// Registers the leader that was spawned, or stops its group if the registry was closed
        /// meanwhile.
        pub(super) fn register(self, leader: Option<u32>) -> std::io::Result<()> {
            let mut live = self.0.live();
            if live.closed {
                drop(live);
                if let Some(leader) = leader {
                    let _exited_already = super::signal_group(leader);
                }
                return Err(closed());
            }
            live.leaders.extend(leader);
            drop(live);
            Ok(())
        }
    }

    impl Drop for Starting<'_> {
        fn drop(&mut self) {
            self.0.live().starting -= 1;
            self.0.settled.notify_all();
        }
    }

    fn closed() -> std::io::Error {
        std::io::Error::other("this process is stopping, no new process is started")
    }

    pub(super) fn spawn(command: &mut Command) -> std::io::Result<Child> {
        let starting = REGISTRY.begin()?;
        let child = command.spawn()?;
        starting.register(child.id())?;
        Ok(child)
    }

    pub(super) fn remove(leader: u32) {
        REGISTRY.remove(leader);
    }

    pub(super) fn close() {
        REGISTRY.close(SPAWN_WAIT);
    }
}

#[cfg(not(unix))]
mod registry {
    use tokio::process::{Child, Command};

    pub(super) fn spawn(command: &mut Command) -> std::io::Result<Child> {
        command.spawn()
    }

    pub(super) const fn remove(_leader: u32) {}
}

#[cfg(unix)]
fn group_of(leader: u32) -> Option<rustix::process::Pid> {
    i32::try_from(leader)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
}

#[cfg(unix)]
fn signal_group(leader: u32) -> Result<(), rustix::io::Errno> {
    use rustix::process::{Signal, kill_process_group};

    group_of(leader).map_or(Ok(()), |group| kill_process_group(group, Signal::KILL))
}

#[cfg(unix)]
fn kill_group(leader: u32) {
    if let Err(error) = signal_group(leader) {
        tracing::debug!("could not kill the process group {leader}: {error}");
    }
}

/// Kills what is left in the group of an exited, not yet reaped leader. An empty group answers
/// `ESRCH`, and Darwin answers `EPERM` for a group of only the zombie leader: neither is logged.
#[cfg(unix)]
fn kill_leftovers(leader: u32) {
    use rustix::io::Errno;

    match signal_group(leader) {
        Ok(()) => {}
        Err(Errno::SRCH | Errno::PERM) => {
            tracing::trace!("no process left in the group of {leader}");
        }
        Err(errno) => tracing::debug!("could not stop the processes left by {leader}: {errno}"),
    }
}

/// Blocks until `leader` has exited, without reaping it, so an exit that happened earlier is
/// seen too. `ECHILD` means the leader was reaped elsewhere.
///
/// Darwin reports a stopped or continued child although only `EXITED` is requested, and with
/// `NOWAIT` the report repeats at once, so any report that is not an exit is retried after a short
/// pause.
#[cfg(unix)]
fn wait_exited(leader: u32) -> Result<(), rustix::io::Errno> {
    use rustix::io::Errno;
    use rustix::process::{WaitId, WaitIdOptions, waitid};

    const STOPPED_RETRY: std::time::Duration = std::time::Duration::from_millis(20);

    let pid = group_of(leader).ok_or(Errno::CHILD)?;
    loop {
        match waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        ) {
            Ok(Some(status)) if status.exited() || status.killed() || status.dumped() => {
                return Ok(());
            }
            Ok(_) => std::thread::sleep(STOPPED_RETRY),
            Err(Errno::INTR) => {}
            Err(errno) => return Err(errno),
        }
    }
}

/// Puts `child` into a new kill-on-close job. A failure is logged and yields `None`: the caller
/// then stops the direct child only. Breakaway is never allowed.
#[cfg(windows)]
fn job_containing(child: &Child) -> Option<win32job::Job> {
    let create = || -> Result<win32job::Job, Box<dyn std::error::Error>> {
        let mut limits = win32job::ExtendedLimitInfo::new();
        limits.limit_kill_on_job_close();
        let job = win32job::Job::create_with_limit_info(&limits)?;
        let process = child
            .raw_handle()
            .ok_or_else(std::io::Error::last_os_error)?;
        job.assign_process(process.addr().cast_signed())?;
        Ok(job)
    };
    create()
        .inspect_err(|error| tracing::debug!("could not create a job object: {error}"))
        .ok()
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::*;

    /// A `sleep` leading its own process group.
    fn group() -> std::io::Result<std::process::Child> {
        use std::os::unix::process::CommandExt as _;

        std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
    }

    /// The registry is per test here: closing the process-wide one would end the other tests.
    #[test]
    fn close_does_not_wait_for_a_hung_spawn_and_stops_it_when_it_finishes() {
        use std::os::unix::process::ExitStatusExt as _;

        let registry = registry::Registry::new();
        let mut registered = group().unwrap();
        let starting = registry.begin().unwrap();
        starting.register(Some(registered.id())).unwrap();
        let hung = registry.begin().unwrap();

        let started = Instant::now();
        registry.close(registry::SPAWN_WAIT);
        let waited = started.elapsed();

        assert_eq!(registered.wait().unwrap().signal(), Some(9));
        assert!(waited >= registry::SPAWN_WAIT, "{waited:?}");
        assert!(waited < Duration::from_secs(10), "{waited:?}");
        let mut late = group().unwrap();
        assert!(hung.register(Some(late.id())).is_err());
        assert_eq!(late.wait().unwrap().signal(), Some(9));
        assert!(registry.begin().is_err());
    }

    #[test]
    fn close_stops_waiting_when_the_spawn_in_flight_ends() {
        let registry = registry::Registry::new();
        let spawning = registry.begin().unwrap();

        std::thread::scope(|scope| {
            let closing = scope.spawn(|| {
                let started = Instant::now();
                registry.close(Duration::from_secs(60));
                started.elapsed()
            });
            // `close` lets go of the lock only to wait, so a refused spawn means it is waiting.
            while registry.begin().is_ok() {
                std::thread::yield_now();
            }
            drop(spawning);

            let waited = closing.join().unwrap();
            assert!(waited < Duration::from_secs(30), "{waited:?}");
        });
    }

    #[test]
    fn releasing_one_group_keeps_the_others_registered() {
        use std::os::unix::process::ExitStatusExt as _;

        let registry = registry::Registry::new();
        let (mut released, mut kept) = (group().unwrap(), group().unwrap());
        for child in [&released, &kept] {
            registry
                .begin()
                .unwrap()
                .register(Some(child.id()))
                .unwrap();
        }

        registry.remove(released.id());
        registry.close(registry::SPAWN_WAIT);

        assert_eq!(kept.wait().unwrap().signal(), Some(9));
        assert!(released.try_wait().unwrap().is_none());
        released.kill().unwrap();
        released.wait().unwrap();
    }

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    /// `sh` running `script` with `$1` bound to `pid_file`.
    fn recording(script: &str, pid_file: &Path) -> Command {
        let mut command = sh(script);
        command.arg("sh").arg(pid_file);
        command
    }

    async fn recorded_pid(pid_file: &Path) -> rustix::process::Pid {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(pid) = std::fs::read_to_string(pid_file)
                .ok()
                .and_then(|text| text.trim().parse().ok())
                .and_then(rustix::process::Pid::from_raw)
            {
                return pid;
            }
            assert!(Instant::now() < deadline, "no pid was recorded");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn is_alive(pid: rustix::process::Pid) -> bool {
        rustix::process::test_kill_process(pid).is_ok()
    }

    async fn assert_gone_soon(pid: rustix::process::Pid) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while is_alive(pid) {
            assert!(Instant::now() < deadline, "process {pid:?} is still alive");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    const LEAVES_A_SLEEP: &str = "sleep 30 </dev/null >/dev/null 2>&1 & echo $! > \"$1\"";

    #[tokio::test]
    async fn dropping_a_process_tree_stops_its_descendants() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("grandchild.pid");
        let mut command = recording("sleep 30 & echo $! > \"$1\"; wait", &pid_file);
        let tree = ProcessTree::spawn(&mut command).unwrap();
        let grandchild = recorded_pid(&pid_file).await;
        drop(tree);
        assert_gone_soon(grandchild).await;
    }

    #[tokio::test]
    async fn killing_a_reaped_process_tree_signals_nothing() {
        let mut tree = ProcessTree::spawn(&mut sh("exit 0")).unwrap();
        tree.wait().await.unwrap();
        assert!(tree.id().is_none());
        assert!(tree.leader.is_none());
        tree.kill();
    }

    #[tokio::test]
    async fn waiting_for_a_process_tree_stops_what_the_leader_left() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("leftover.pid");
        let mut tree = ProcessTree::spawn(&mut recording(LEAVES_A_SLEEP, &pid_file)).unwrap();
        assert!(tree.wait().await.unwrap().success());
        assert_gone_soon(recorded_pid(&pid_file).await).await;
        assert!(tree.id().is_none());
    }

    #[tokio::test]
    async fn waiting_for_the_leader_keeps_what_it_left_running() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("leftover.pid");
        let mut tree = ProcessTree::spawn(&mut recording(LEAVES_A_SLEEP, &pid_file)).unwrap();
        assert!(tree.wait_leader().await.unwrap().success());
        let left = recorded_pid(&pid_file).await;
        drop(tree);
        assert!(is_alive(left), "a normal exit signalled the group");
        rustix::process::kill_process(left, rustix::process::Signal::KILL).unwrap();
    }

    #[tokio::test]
    async fn waiting_for_a_process_tree_ignores_a_stopped_leader() {
        let mut tree = ProcessTree::spawn(&mut sh("kill -STOP $$")).unwrap();
        let waited = tokio::time::timeout(Duration::from_millis(500), tree.wait()).await;
        assert!(waited.is_err(), "a stopped leader ended the wait");
        tree.kill_and_wait().await.unwrap();
    }

    #[tokio::test]
    async fn waiting_for_a_reaped_process_tree_returns_the_status() {
        let mut tree = ProcessTree::spawn(&mut sh("exit 3")).unwrap();
        assert_eq!(tree.wait_leader().await.unwrap().code(), Some(3));
        assert_eq!(tree.wait().await.unwrap().code(), Some(3));
    }

    #[tokio::test]
    async fn a_leader_reaped_elsewhere_gets_no_signal_after_the_wait() {
        use rustix::process::{WaitOptions, waitpid};

        let mut tree = ProcessTree::spawn(&mut sh("exit 0")).unwrap();
        let leader = group_of(tree.id().unwrap());
        waitpid(leader, WaitOptions::empty()).unwrap();
        let _ = tree.wait().await;
        assert!(tree.leader.is_none());
    }
}
