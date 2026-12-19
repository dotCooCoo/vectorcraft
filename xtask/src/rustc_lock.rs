//! The rustc wrapper of `cargo xtask ci archive`'s build: the library test harnesses of the largest
//! crates compile one at a time, alone.
//!
//! `ci archive` builds every shard's tests with one cargo command, which shares one feature
//! resolution and one compile of each dependency. Cargo would also compile the library test
//! harnesses of vectorcraft-engine and vectorcraft-ui-egui at the same time, and each takes about
//! 16 and 13 GiB of memory to compile: more than the 16 GB hosted runner has. With [`LOCK_ENV`]
//! set, the build's `RUSTC_WRAPPER` is xtask itself, and [`wrap`] runs each compile under a file
//! lock: one of [`ALONE`]'s test harnesses takes it exclusively, every other compile shares it. So
//! such a harness starts only when no other compile is running, and nothing else starts until it
//! ends; the other compiles still run in parallel up to Cargo's job count. A `RUSTC_WRAPPER` set
//! before (sccache, say) still runs, inside the lock. Cargo's fingerprints leave the wrapper out,
//! so the archive commands and later builds find the units fresh without it.
//!
//! A compile that waits for the lock keeps its Cargo job slot, so through Cargo's jobserver a
//! harness that runs alone gets only the slots that are left. [`wrap`] gives it a jobserver of its
//! own with every slot of the build: `CARGO_BUILD_JOBS`, or one per CPU ([`job_count`]). It does not
//! read `build.jobs` from a Cargo config file, and `ci archive` passes cargo no `--jobs`.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

/// The lock file of a build that runs through [`wrap`]; set only on that build's commands.
pub const LOCK_ENV: &str = "XTASK_RUSTC_LOCK";

/// The `RUSTC_WRAPPER` that was set before the build, which [`wrap`] runs rustc through.
const INNER_ENV: &str = "XTASK_RUSTC_INNER_WRAPPER";

/// The crates (rustc's `--crate-name`) whose library test harness compiles alone.
pub const ALONE: [&str; 2] = ["vectorcraft_engine", "vectorcraft_ui_egui"];

/// Sets `cmd`, a cargo command of `ci archive`, to run its compiles through [`wrap`] with the lock
/// file `lock`; a `RUSTC_WRAPPER` already in the environment runs inside it.
pub fn locked(cmd: &mut Command, lock: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("ci archive: the path of xtask, for RUSTC_WRAPPER: {e}"))?;
    if let Some(inner) = std::env::var_os("RUSTC_WRAPPER").filter(|w| !w.is_empty()) {
        cmd.env(INNER_ENV, inner);
    }
    cmd.env("RUSTC_WRAPPER", exe).env(LOCK_ENV, lock);
    Ok(())
}

/// The lock file of this `ci archive`, in the temporary directory.
pub fn lock_file() -> PathBuf {
    std::env::temp_dir().join(format!("xtask-rustc-{}.lock", std::process::id()))
}

/// Whether the rustc invocation `args` (without the rustc path) compiles the library or binary test
/// harness of an [`ALONE`] crate.
fn alone(args: &[OsString]) -> bool {
    crate_name(args).is_some_and(|name| ALONE.iter().any(|a| name == OsStr::new(a))) && args.iter().any(|a| a == "--test")
}

/// rustc's `--crate-name`, or `None` for an invocation that compiles no crate (`-vV`, `--print`).
fn crate_name(args: &[OsString]) -> Option<&OsString> {
    args.windows(2).find(|w| w[0] == "--crate-name").map(|w| &w[1])
}

/// Cargo runs `xtask <rustc> <args>...` as `RUSTC_WRAPPER`: runs rustc (through the wrapper that
/// was set before, if any) under the lock `lock`, and exits with its status.
pub fn wrap(lock: &Path, argv: &[OsString]) -> ExitCode {
    let Some((rustc, args)) = argv.split_first() else {
        eprintln!("xtask: {LOCK_ENV} is set, and cargo passed no rustc to wrap");
        return ExitCode::from(2);
    };
    let alone = alone(args);
    // The lock is released when `_held` drops, after rustc exits.
    let _held = match crate_name(args).map(|_| take(lock, alone)) {
        Some(Err(e)) => {
            eprintln!("xtask: rustc lock {}: {e}", lock.display());
            return ExitCode::from(2);
        }
        Some(Ok(file)) => Some(file),
        None => None,
    };
    let mut c = match std::env::var_os(INNER_ENV).filter(|w| !w.is_empty()) {
        Some(inner) => {
            let mut c = Command::new(inner);
            c.arg(rustc);
            c
        }
        None => Command::new(rustc),
    };
    c.args(args).env_remove(LOCK_ENV).env_remove(INNER_ENV);
    // The jobserver stays open until rustc exits.
    let _jobs = match alone.then(|| own_jobserver(&mut c, own_jobs())).transpose() {
        Ok(client) => client,
        Err(e) => {
            eprintln!("xtask: the jobserver of a compile that runs alone: {e}");
            return ExitCode::from(2);
        }
    };
    match c.status() {
        Ok(status) => status.code().and_then(|code| u8::try_from(code).ok()).map_or(ExitCode::FAILURE, ExitCode::from),
        Err(e) => {
            eprintln!("xtask: failed to run {}: {e}", rustc.to_string_lossy());
            ExitCode::FAILURE
        }
    }
}

/// Gives `cmd`, a rustc command, a jobserver of its own with `jobs` slots in place of Cargo's.
/// rustc holds one slot without asking, so the jobserver offers the other `jobs - 1`.
fn own_jobserver(cmd: &mut Command, jobs: usize) -> std::io::Result<jobserver::Client> {
    let client = jobserver::Client::new(jobs.saturating_sub(1))?;
    client.configure(cmd);
    Ok(client)
}

/// [`job_count`] of this process's environment and machine.
fn own_jobs() -> usize {
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    job_count(std::env::var("CARGO_BUILD_JOBS").ok().as_deref(), cpus)
}

/// Cargo's job count for the value `jobs` of `CARGO_BUILD_JOBS` on a machine with `cpus` CPUs. A
/// negative value counts back from the CPUs; without a number it is one job per CPU.
fn job_count(jobs: Option<&str>, cpus: usize) -> usize {
    match jobs.and_then(|j| j.trim().parse::<isize>().ok()) {
        Some(n) if n > 0 => n.unsigned_abs(),
        Some(n) if n < 0 => cpus.saturating_sub(n.unsigned_abs()).max(1),
        _ => cpus,
    }
}

/// A lock that [`take`] holds; dropping it unlocks the file.
///
/// On Unix, closing the file alone releases the lock only when no other copy of its descriptor is
/// open: a process forked by another thread holds a copy until it runs its program. Unlocking
/// releases the lock for every copy.
struct Held(File);

impl Drop for Held {
    fn drop(&mut self) {
        // When unlocking fails, the lock is released when the last copy of the descriptor closes.
        let _ = self.0.unlock();
    }
}

/// Opens `lock` and locks it, exclusively when `exclusive`, shared otherwise.
fn take(lock: &Path, exclusive: bool) -> std::io::Result<Held> {
    let file = File::options().read(true).write(true).create(true).truncate(false).open(lock)?;
    if exclusive {
        file.lock()?;
    } else {
        file.lock_shared()?;
    }
    Ok(Held(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn only_the_test_harness_of_a_large_crate_compiles_alone() {
        assert!(alone(&args(&["--crate-name", "vectorcraft_engine", "--edition=2024", "--test", "src/lib.rs"])));
        assert!(alone(&args(&["--crate-name", "vectorcraft_ui_egui", "--test", "src/lib.rs"])));
        // The library itself, another crate's harness, and a crate whose name only starts the same.
        assert!(!alone(&args(&["--crate-name", "vectorcraft_engine", "--crate-type", "lib", "src/lib.rs"])));
        assert!(!alone(&args(&["--crate-name", "vectorcraft_text", "--test", "src/lib.rs"])));
        assert!(!alone(&args(&["--crate-name", "vectorcraft_engine_extra", "--test", "src/lib.rs"])));
        // A crate's name elsewhere on the command line is not its `--crate-name`.
        assert!(!alone(&args(&["--crate-name", "vectorcraft_text", "--cfg", "vectorcraft_engine", "--test"])));
        assert_eq!(crate_name(&args(&["-vV"])), None);
    }

    #[test]
    fn a_compile_that_runs_alone_gets_every_job_slot() {
        let mut c = Command::new("rustc");
        // Cargo's jobserver, whose slots the compiles waiting for the lock hold.
        let cargos = "-j --jobserver-fds=9001,9002 --jobserver-auth=9001,9002";
        c.env("CARGO_MAKEFLAGS", cargos);
        let client = own_jobserver(&mut c, 4).unwrap();
        assert_eq!(client.available().unwrap(), 3, "three slots besides the one rustc holds without asking");
        let flags = c.get_envs().find(|(k, _)| *k == "CARGO_MAKEFLAGS").and_then(|(_, v)| v).unwrap().to_string_lossy();
        assert!(flags.contains("--jobserver-auth=") && flags != cargos, "{flags}");
        assert_eq!(own_jobserver(&mut c, 1).unwrap().available().unwrap(), 0);
    }

    #[test]
    fn the_job_count_is_cargos() {
        assert_eq!(job_count(None, 4), 4);
        assert_eq!(job_count(Some("2"), 4), 2);
        assert_eq!(job_count(Some("8"), 4), 8);
        assert_eq!(job_count(Some("-1"), 4), 3);
        assert_eq!(job_count(Some("-9"), 4), 1, "at least one");
        assert_eq!(job_count(Some("default"), 4), 4);
        assert_eq!(job_count(Some(""), 4), 4);
    }

    #[test]
    fn an_exclusive_lock_waits_for_shared_holders_and_shared_holders_share() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("rustc.lock");
        let first = take(&lock, false).unwrap();
        let second = take(&lock, false).unwrap();
        let other = File::options().read(true).write(true).open(&lock).unwrap();
        assert!(matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)), "a shared holder keeps the exclusive lock out");
        drop((first, second, other));
        let alone = take(&lock, true).unwrap();
        let shared = File::options().read(true).open(&lock).unwrap();
        assert!(matches!(shared.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)), "the exclusive holder keeps shared compiles out");
        drop(alone);
        shared.try_lock_shared().unwrap();
    }

    #[test]
    fn a_released_lock_is_free_while_a_copy_of_its_descriptor_is_still_open() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("rustc.lock");
        let alone = take(&lock, true).unwrap();
        // A process that another test thread forks holds a copy like this until it runs its program.
        let copy = alone.0.try_clone().unwrap();
        let shared = File::options().read(true).open(&lock).unwrap();
        assert!(matches!(shared.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)), "the exclusive holder keeps shared compiles out");
        drop(alone);
        assert!(shared.try_lock_shared().is_ok(), "dropping the holder frees the lock while the copy is still open");
        drop(copy);
    }
}
