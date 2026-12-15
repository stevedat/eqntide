//! A per-user instance lock and local socket, independent of the Office bridge.

use eqntide::config::ensure_private_dir;
#[cfg(unix)]
use eqntide::config::{effective_uid, ensure_private_dir_with_owner};
use std::collections::hash_map::DefaultHasher;
use std::fs::{File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};

#[cfg(not(unix))]
use interprocess::local_socket::{
    prelude::*, GenericNamespaced, Listener, ListenerOptions, Stream,
};

use fs2::FileExt;

use crate::{Event, EventSender as Sender};

const MAX_IPC_CONCURRENT: usize = 8;
const MAX_IPC_LINE_BYTES: u64 = 1024 * 1024;
const IPC_READ_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(unix)]
const MAX_UNIX_SOCKET_PATH_BYTES: usize = 96;

/// Exclusive single-instance lock guard and local IPC socket cleanup handle.
pub struct Instance {
    _lock: File,
    endpoint_path: Option<PathBuf>,
    socket_path: Option<PathBuf>,
    ipc_secret: String,
}

impl Instance {
    /// Return the per-user IPC verification secret so diagnostics can redact it.
    pub fn ipc_secret(&self) -> &str {
        &self.ipc_secret
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if let Some(path) = &self.endpoint_path {
            let _ = std::fs::remove_file(path);
        }
        if let Some(path) = &self.socket_path {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Acquires the single-instance lock or forwards `args` to the already-running instance.
///
/// Returns `Ok(None)` when `args` were delivered to an existing primary process.
pub fn acquire(args: &[String], tx: Sender<Event>) -> io::Result<Option<Instance>> {
    let primary_dir = primary_data_dir()?;
    acquire_in(&primary_dir, args, tx)
}

/// Acquires the single-instance lock or forwards `args` using an explicit state directory.
pub(crate) fn acquire_in(
    dir: &Path,
    args: &[String],
    tx: Sender<Event>,
) -> io::Result<Option<Instance>> {
    acquire_in_with_timeout(dir, args, tx, IPC_READ_TIMEOUT)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct IpcEnvelope {
    secret: String,
    args: Vec<String>,
}

struct WorkerSlotGuard {
    active: Arc<AtomicUsize>,
}

#[cfg(unix)]
#[derive(Clone, Copy)]
struct UnixSocketEnv<'a> {
    runtime_dir: Option<&'a Path>,
    temp_root: &'a Path,
    expected_uid: u32,
}

impl Drop for WorkerSlotGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

fn acquire_in_with_timeout(
    dir: &Path,
    args: &[String],
    tx: Sender<Event>,
    read_timeout: Duration,
) -> io::Result<Option<Instance>> {
    #[cfg(unix)]
    {
        let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        let temp_root = std::env::temp_dir();
        let env = UnixSocketEnv {
            runtime_dir: runtime_dir.as_deref(),
            temp_root: &temp_root,
            expected_uid: effective_uid(),
        };
        acquire_in_with_unix_env(dir, args, tx, read_timeout, env)
    }
    #[cfg(not(unix))]
    {
        let (lock, lock_path) = open_lock_file_in(dir)?;
        acquire_with_lock(lock, lock_path, args, tx, read_timeout)
    }
}

#[cfg(unix)]
fn acquire_in_with_unix_env(
    dir: &Path,
    args: &[String],
    tx: Sender<Event>,
    read_timeout: Duration,
    env: UnixSocketEnv<'_>,
) -> io::Result<Option<Instance>> {
    let (lock, lock_path) = open_lock_file_in(dir)?;
    acquire_with_lock(lock, lock_path, args, tx, read_timeout, env)
}

fn acquire_with_lock(
    lock: File,
    lock_path: PathBuf,
    args: &[String],
    tx: Sender<Event>,
    read_timeout: Duration,
    #[cfg(unix)] env: UnixSocketEnv<'_>,
) -> io::Result<Option<Instance>> {
    let state_dir = lock_path
        .parent()
        .ok_or_else(|| io::Error::other("lock path has no parent directory"))?;
    let endpoint_path = lock_path.with_file_name("desktop.endpoint");

    // Hash the per-user path to keep fallback socket / Windows pipe names short.
    let mut hasher = DefaultHasher::new();
    lock_path.hash(&mut hasher);
    let base_name = format!("eqntide-desktop-{:x}", hasher.finish());

    #[cfg(unix)]
    let resolved_socket_path = resolve_unix_socket_path_with(state_dir, &base_name, env)?;
    #[cfg(unix)]
    let default_endpoint = resolved_socket_path.to_string_lossy().into_owned();
    #[cfg(not(unix))]
    let default_endpoint = base_name.clone();

    if let Err(error) = lock.try_lock_exclusive() {
        if !is_contended(&error) {
            return Err(io::Error::new(
                error.kind(),
                format!("Failed to acquire lock '{}': {error}", lock_path.display()),
            ));
        }

        let mut acquired_after_wait = false;
        let mut last: Option<(String, io::Error)> = None;
        for _ in 0..40 {
            let target_name = read_endpoint_name(&endpoint_path, &default_endpoint);
            match connect_ipc_client(&target_name) {
                Ok(mut stream) => {
                    let secret = load_or_create_ipc_secret(state_dir)?;
                    let payload = IpcEnvelope {
                        secret,
                        args: args.to_vec(),
                    };
                    serde_json::to_writer(&mut stream, &payload)?;
                    stream.write_all(b"\n")?;
                    return Ok(None);
                }
                Err(err) => {
                    last = Some((target_name, err));
                }
            }

            if lock.try_lock_exclusive().is_ok() {
                acquired_after_wait = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        if !acquired_after_wait {
            return Err(match last {
                Some((pipe_name, err)) if err.kind() == io::ErrorKind::PermissionDenied => {
                    io::Error::new(
                        err.kind(),
                        format!(
                            "EqnTide is already running, but access to its IPC pipe '{pipe_name}' was denied ({err}). Switch to the open EqnTide window or close it from Task Manager first."
                        ),
                    )
                }
                Some((pipe_name, err)) => io::Error::new(
                    err.kind(),
                    format!("Failed to connect to running EqnTide instance ('{pipe_name}'): {err}"),
                ),
                None => io::Error::other("Desktop did not accept the launch request"),
            });
        }
    }

    let ipc_secret = load_or_create_ipc_secret(state_dir)?;
    let active_workers = Arc::new(AtomicUsize::new(0));

    #[cfg(unix)]
    let socket_path = {
        let listener = bind_unix_listener_with(&resolved_socket_path, env.expected_uid)?;
        let active_name = resolved_socket_path.to_string_lossy().into_owned();
        let _ = write_private_file(&endpoint_path, active_name.as_bytes());
        spawn_unix_accept_loop(
            listener,
            tx,
            ipc_secret.clone(),
            active_workers,
            read_timeout,
        );
        Some(resolved_socket_path)
    };

    #[cfg(not(unix))]
    let socket_path = {
        let _ = read_timeout;
        let (listener, active_name) = bind_listener(&base_name)?;
        let _ = write_private_file(&endpoint_path, active_name.as_bytes());
        spawn_named_pipe_accept_loop(listener, tx, ipc_secret.clone(), active_workers);
        None
    };

    Ok(Some(Instance {
        _lock: lock,
        endpoint_path: Some(endpoint_path),
        socket_path,
        ipc_secret,
    }))
}

fn try_acquire_worker_slot(active: &Arc<AtomicUsize>) -> Option<WorkerSlotGuard> {
    loop {
        let current = active.load(Ordering::Acquire);
        if current >= MAX_IPC_CONCURRENT {
            return None;
        }
        if active
            .compare_exchange_weak(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Some(WorkerSlotGuard {
                active: Arc::clone(active),
            });
        }
    }
}

#[cfg(unix)]
fn connect_ipc_client(target: &str) -> io::Result<UnixStream> {
    UnixStream::connect(target)
}

#[cfg(not(unix))]
fn connect_ipc_client(target: &str) -> io::Result<Stream> {
    Stream::connect(target.to_owned().to_ns_name::<GenericNamespaced>()?)
}

#[cfg(unix)]
fn resolve_unix_socket_path_with(
    state_dir: &Path,
    base_name: &str,
    env: UnixSocketEnv<'_>,
) -> io::Result<PathBuf> {
    let primary = state_dir.join("desktop.sock");
    if primary.as_os_str().as_encoded_bytes().len() <= MAX_UNIX_SOCKET_PATH_BYTES {
        ensure_private_dir_with_owner(state_dir, env.expected_uid)?;
        return Ok(primary);
    }

    if let Some(rt_dir) = env.runtime_dir.filter(|dir| dir.is_absolute()) {
        if ensure_private_dir_with_owner(rt_dir, env.expected_uid).is_ok() {
            let candidate_dir = rt_dir.join("eqntide");
            let candidate = candidate_dir.join(format!("{base_name}.sock"));
            if candidate.as_os_str().as_encoded_bytes().len() <= MAX_UNIX_SOCKET_PATH_BYTES
                && ensure_private_dir_with_owner(&candidate_dir, env.expected_uid).is_ok()
            {
                return Ok(candidate);
            }
        }
    }

    let (fallback_dir, fallback_sock) = unix_fallback_socket_path(env.temp_root, base_name);
    ensure_private_dir_with_owner(&fallback_dir, env.expected_uid)?;
    Ok(fallback_sock)
}

#[cfg(unix)]
fn unix_fallback_socket_path(temp_root: &Path, base_name: &str) -> (PathBuf, PathBuf) {
    let full_dir = temp_root.join(format!("{base_name}.d"));
    let full_sock = full_dir.join("d.sock");
    if full_sock.as_os_str().as_encoded_bytes().len() <= MAX_UNIX_SOCKET_PATH_BYTES {
        return (full_dir, full_sock);
    }

    let short_hash = base_name
        .strip_prefix("eqntide-desktop-")
        .unwrap_or(base_name);
    let compact_name = format!("eq-{short_hash}");
    let compact_dir = temp_root.join(&compact_name);
    let compact_sock = compact_dir.join("s");
    if compact_sock.as_os_str().as_encoded_bytes().len() <= MAX_UNIX_SOCKET_PATH_BYTES {
        return (compact_dir, compact_sock);
    }

    let tmp_dir = Path::new("/tmp").join(compact_name);
    let tmp_sock = tmp_dir.join("s");
    (tmp_dir, tmp_sock)
}

#[cfg(unix)]
fn bind_unix_listener_with(socket_path: &Path, expected_uid: u32) -> io::Result<UnixListener> {
    if let Some(parent) = socket_path.parent() {
        ensure_private_dir_with_owner(parent, expected_uid)?;
    }
    // Safe because the caller holds the exclusive per-user desktop.lock and verified parent.
    if std::fs::symlink_metadata(socket_path).is_ok() {
        let _ = std::fs::remove_file(socket_path);
    }
    let listener = UnixListener::bind(socket_path).map_err(|err| {
        io::Error::new(
            err.kind(),
            format!(
                "Failed to create IPC listener '{}': {err}",
                socket_path.display()
            ),
        )
    })?;
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600));
    Ok(listener)
}

#[cfg(unix)]
fn spawn_unix_accept_loop(
    listener: UnixListener,
    tx: Sender<Event>,
    ipc_secret: String,
    active_workers: Arc<AtomicUsize>,
    read_timeout: Duration,
) {
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let Some(slot_guard) = try_acquire_worker_slot(&active_workers) else {
                drop(stream);
                continue;
            };
            let events = tx.clone();
            let secret = ipc_secret.clone();
            std::thread::spawn(move || {
                let _guard = slot_guard;
                let _ = stream.set_read_timeout(Some(read_timeout));
                let mut line = String::new();
                if BufReader::new(stream.take(MAX_IPC_LINE_BYTES))
                    .read_line(&mut line)
                    .is_ok()
                {
                    if let Some(args) = verify_ipc_payload(&line, &secret) {
                        let _ = events.send(Event::Launch(args));
                    }
                }
            });
        }
    });
}

#[cfg(not(unix))]
fn spawn_named_pipe_accept_loop(
    listener: Listener,
    tx: Sender<Event>,
    ipc_secret: String,
    active_workers: Arc<AtomicUsize>,
) {
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let Some(slot_guard) = try_acquire_worker_slot(&active_workers) else {
                drop(stream);
                continue;
            };
            let events = tx.clone();
            let secret = ipc_secret.clone();
            std::thread::spawn(move || {
                let _guard = slot_guard;
                let mut line = String::new();
                if BufReader::new(stream.take(MAX_IPC_LINE_BYTES))
                    .read_line(&mut line)
                    .is_ok()
                {
                    if let Some(args) = verify_ipc_payload(&line, &secret) {
                        let _ = events.send(Event::Launch(args));
                    }
                }
            });
        }
    });
}

fn primary_data_dir() -> io::Result<PathBuf> {
    eqntide::config::data_local_dir().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "Failed to locate per-user EqnTide local data directory",
        )
    })
}

fn open_lock_file_in(dir: &Path) -> io::Result<(File, PathBuf)> {
    open_lock_in(dir).map_err(|err| {
        io::Error::new(
            err.kind(),
            format!("Failed to open lock file in '{}': {err}", dir.display()),
        )
    })
}

fn open_lock_in(dir: &Path) -> io::Result<(File, PathBuf)> {
    ensure_private_dir(dir)?;
    let lock_path = dir.join("desktop.lock");
    match open_private_rw(&lock_path) {
        Ok(file) => Ok((file, lock_path)),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            // A previous elevated run or read-only lock file inside the user's
            // own data directory can block write access.
            let _ = std::fs::remove_file(&lock_path);
            let file = open_private_rw(&lock_path)?;
            Ok((file, lock_path))
        }
        Err(err) => Err(err),
    }
}

fn open_private_rw(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn write_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent_dir| !parent_dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    ensure_private_dir(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn is_contended(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock
        || error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
        || error.raw_os_error() == Some(33) // ERROR_LOCK_VIOLATION on Windows
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&left_byte, &right_byte) in left.iter().zip(right.iter()) {
        diff |= left_byte ^ right_byte;
    }
    diff == 0
}

fn load_or_create_ipc_secret(dir: &Path) -> io::Result<String> {
    ensure_private_dir(dir)?;
    let secret_path = dir.join("ipc.secret");
    if let Ok(raw) = std::fs::read_to_string(&secret_path) {
        let trimmed = raw.trim();
        if trimmed.len() >= 16 && trimmed.bytes().all(|byte| byte.is_ascii_graphic()) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ =
                    std::fs::set_permissions(&secret_path, std::fs::Permissions::from_mode(0o600));
            }
            return Ok(trimmed.to_owned());
        }
    }
    let secret = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    write_private_file(&secret_path, format!("{secret}\n").as_bytes())?;
    Ok(secret)
}

fn verify_ipc_payload(line: &str, expected_secret: &str) -> Option<Vec<String>> {
    let envelope: IpcEnvelope = serde_json::from_str(line).ok()?;
    if constant_time_eq(envelope.secret.as_bytes(), expected_secret.as_bytes()) {
        Some(envelope.args)
    } else {
        None
    }
}

fn read_endpoint_name(endpoint_path: &Path, fallback: &str) -> String {
    std::fs::read_to_string(endpoint_path)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

#[cfg(not(unix))]
fn try_bind_listener(name: &str) -> io::Result<Listener> {
    ListenerOptions::new()
        .name(name.to_ns_name::<GenericNamespaced>()?)
        .try_overwrite(true)
        .create_sync()
}

#[cfg(not(unix))]
fn bind_listener(base_name: &str) -> io::Result<(Listener, String)> {
    // On Windows, interprocess creates named pipes with FILE_FLAG_FIRST_PIPE_INSTANCE,
    // which returns ERROR_ACCESS_DENIED (os error 5) if any handle to the same pipe
    // name still exists (for example while an exiting instance finishes tearing down).
    let mut last_err = None;
    for attempt in 0..4 {
        match try_bind_listener(base_name) {
            Ok(listener) => return Ok((listener, base_name.to_string())),
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::AddrInUse
                ) =>
            {
                last_err = Some(err);
                if attempt < 3 {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            Err(err) => {
                return Err(io::Error::new(
                    err.kind(),
                    format!("Failed to create IPC listener '{base_name}': {err}"),
                ));
            }
        }
    }

    // Fall back to a unique per-process pipe name; we hold the exclusive file lock
    // and publish the active pipe name in desktop.endpoint for secondary launches.
    let pid = std::process::id();
    for attempt in 0..8 {
        let candidate = format!("{base_name}-{pid}-{attempt}");
        match try_bind_listener(&candidate) {
            Ok(listener) => return Ok((listener, candidate)),
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::AddrInUse
                ) =>
            {
                last_err = Some(err);
            }
            Err(err) => {
                return Err(io::Error::new(
                    err.kind(),
                    format!("Failed to create IPC listener '{candidate}': {err}"),
                ));
            }
        }
    }

    let err = last_err.unwrap_or_else(|| io::Error::other("Unknown IPC listener error"));
    Err(io::Error::new(
        err.kind(),
        format!("Failed to create IPC listener '{base_name}': {err}"),
    ))
}

#[cfg(test)]
mod tests;
