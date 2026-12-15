use super::*;
use std::sync::mpsc;

#[test]
fn verify_ipc_payload_rejects_unauthenticated_and_wrong_secret_messages() {
    let secret = "0123456789abcdef0123456789abcdef";
    assert!(verify_ipc_payload(r#"["eqntide://open"]"#, secret).is_none());
    assert!(
        verify_ipc_payload(r#"{"secret":"wrong","args":["eqntide://open"]}"#, secret).is_none()
    );
    let accepted = verify_ipc_payload(
        &serde_json::to_string(&IpcEnvelope {
            secret: secret.into(),
            args: vec!["eqntide://open?tab=batch".into()],
        })
        .unwrap(),
        secret,
    );
    assert_eq!(accepted, Some(vec!["eqntide://open?tab=batch".into()]));
}

#[test]
fn acquire_in_rejects_unauthenticated_socket_messages_and_accepts_second_instance() {
    let dir = tempfile::tempdir().unwrap();
    let (raw_tx, rx) = mpsc::channel();
    let sender = Sender::new(raw_tx);
    let primary = acquire_in(dir.path(), &[], sender.clone())
        .unwrap()
        .unwrap();
    assert!(primary.ipc_secret().len() >= 32);

    // 1. Unauthenticated raw Vec<String> write to the active socket must be ignored.
    let endpoint = read_endpoint_name(&dir.path().join("desktop.endpoint"), "");
    assert!(!endpoint.is_empty());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let sock_path = PathBuf::from(&endpoint);
        assert!(sock_path.exists(), "expected file-backed unix socket");
        let parent_mode = std::fs::metadata(sock_path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(parent_mode, 0o700);
    }

    let mut rogue = connect_ipc_client(&endpoint).unwrap();
    rogue
        .write_all(b"[\"eqntide://open?tab=batch\"]\n")
        .unwrap();
    drop(rogue);
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());

    // 2. Legitimate second instance sharing the per-user state dir delivers its args.
    let secondary = acquire_in(
        dir.path(),
        &["eqntide://open?tab=batch".to_string()],
        sender,
    )
    .unwrap();
    assert!(secondary.is_none());
    match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
        Event::Launch(args) => assert_eq!(args, vec!["eqntide://open?tab=batch"]),
        _ => panic!("expected Event::Launch"),
    }

    // Dropping primary removes desktop.endpoint and (on Unix) desktop.sock.
    drop(primary);
    assert!(!dir.path().join("desktop.endpoint").exists());
    #[cfg(unix)]
    assert!(!Path::new(&endpoint).exists());
}

#[cfg(unix)]
#[test]
fn unix_ipc_bounds_idle_connections_and_supports_long_state_dir_fallback() {
    // 1. Idle clients exceeding MAX_IPC_CONCURRENT time out and release worker slots.
    let dir = tempfile::tempdir().unwrap();
    let (raw_tx, rx) = mpsc::channel();
    let sender = Sender::new(raw_tx);
    let _primary =
        acquire_in_with_timeout(dir.path(), &[], sender.clone(), Duration::from_millis(120))
            .unwrap()
            .unwrap();

    let endpoint = read_endpoint_name(&dir.path().join("desktop.endpoint"), "");
    let mut idle_clients = Vec::new();
    for _ in 0..(MAX_IPC_CONCURRENT + 4) {
        idle_clients.push(connect_ipc_client(&endpoint).unwrap());
    }

    // Wait past the short read timeout so idle worker slots are reclaimed.
    std::thread::sleep(Duration::from_millis(250));
    let secondary = acquire_in(
        dir.path(),
        &["eqntide://open?session=after-idle".to_string()],
        sender,
    )
    .unwrap();
    assert!(secondary.is_none());
    match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
        Event::Launch(args) => assert_eq!(args, vec!["eqntide://open?session=after-idle"]),
        _ => panic!("expected Event::Launch"),
    }
    drop(idle_clients);

    // 2. Deep state directory (>96 bytes) falls back cleanly to a short 0700 socket path.
    let deep_root = tempfile::tempdir().unwrap();
    let temp_fallback = tempfile::tempdir().unwrap();
    let deep_dir = deep_root
        .path()
        .join("very-long-directory-segment-one-0123456789")
        .join("very-long-directory-segment-two-0123456789")
        .join("very-long-directory-segment-three-0123456789");
    let uid = effective_uid();
    let deep_env = UnixSocketEnv {
        runtime_dir: None,
        temp_root: temp_fallback.path(),
        expected_uid: uid,
    };
    let (deep_tx, deep_rx) = mpsc::channel();
    let deep_sender = Sender::new(deep_tx);
    let deep_primary = acquire_in_with_unix_env(
        &deep_dir,
        &[],
        deep_sender.clone(),
        IPC_READ_TIMEOUT,
        deep_env,
    )
    .unwrap()
    .unwrap();
    let deep_endpoint = read_endpoint_name(&deep_dir.join("desktop.endpoint"), "");
    assert!(deep_endpoint.len() <= MAX_UNIX_SOCKET_PATH_BYTES);
    assert!(Path::new(&deep_endpoint).starts_with(temp_fallback.path()));
    let deep_secondary = acquire_in_with_unix_env(
        &deep_dir,
        &["eqntide://open?session=deep".to_string()],
        deep_sender,
        IPC_READ_TIMEOUT,
        deep_env,
    )
    .unwrap();
    assert!(deep_secondary.is_none());
    match deep_rx.recv_timeout(Duration::from_secs(2)).unwrap() {
        Event::Launch(args) => assert_eq!(args, vec!["eqntide://open?session=deep"]),
        _ => panic!("expected Event::Launch"),
    }
    drop(deep_primary);
    assert!(!Path::new(&deep_endpoint).exists());
}

#[cfg(unix)]
#[test]
fn unix_socket_short_path_fallback_verifies_ownership_type_and_permissions_before_bind() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let uid = effective_uid();
    let other_uid = if uid == 0 { 1 } else { 0 };

    let deep_state_root = tempfile::tempdir().unwrap();
    let deep_state_dir = deep_state_root
        .path()
        .join("segment-alpha-0123456789abcdef0123456789")
        .join("segment-bravo-0123456789abcdef0123456789")
        .join("segment-charlie-0123456789abcdef0123456789");
    std::fs::create_dir_all(&deep_state_dir).unwrap();
    let lock_path = deep_state_dir.join("desktop.lock");
    let mut hasher = DefaultHasher::new();
    lock_path.hash(&mut hasher);
    let base_name = format!("eqntide-desktop-{:x}", hasher.finish());

    // 1. Owned fallback directory (even with unusable relative XDG_RUNTIME_DIR) is tightened to 0700.
    let owned_temp = tempfile::tempdir().unwrap();
    let (expected_fallback_dir, stale_socket) =
        unix_fallback_socket_path(owned_temp.path(), &base_name);
    std::fs::create_dir(&expected_fallback_dir).unwrap();
    std::fs::set_permissions(
        &expected_fallback_dir,
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(&stale_socket, b"stale").unwrap();
    let (owned_tx, _owned_rx) = mpsc::channel();
    let primary = acquire_in_with_unix_env(
        &deep_state_dir,
        &[],
        Sender::new(owned_tx),
        IPC_READ_TIMEOUT,
        UnixSocketEnv {
            runtime_dir: Some(Path::new("relative-unusable-runtime-dir")),
            temp_root: owned_temp.path(),
            expected_uid: uid,
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        std::fs::metadata(&expected_fallback_dir)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    drop(primary);

    // 2. Symlink at fallback directory aborts before removing existing socket or changing target mode.
    let symlink_temp = tempfile::tempdir().unwrap();
    let target_dir = symlink_temp.path().join("real-target");
    std::fs::create_dir(&target_dir).unwrap();
    std::fs::set_permissions(&target_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (fallback_link, fallback_sock) = unix_fallback_socket_path(symlink_temp.path(), &base_name);
    let sock_name = fallback_sock.file_name().unwrap();
    let protected_sock = target_dir.join(sock_name);
    std::fs::write(&protected_sock, b"keep-socket").unwrap();
    symlink(&target_dir, &fallback_link).unwrap();
    let (sym_tx, _sym_rx) = mpsc::channel();
    assert!(acquire_in_with_unix_env(
        &deep_state_dir,
        &[],
        Sender::new(sym_tx),
        IPC_READ_TIMEOUT,
        UnixSocketEnv {
            runtime_dir: None,
            temp_root: symlink_temp.path(),
            expected_uid: uid,
        },
    )
    .is_err());
    assert_eq!(
        std::fs::metadata(&target_dir).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert_eq!(std::fs::read(&protected_sock).unwrap(), b"keep-socket");

    // 3. Non-directory at fallback path aborts setup.
    let file_temp = tempfile::tempdir().unwrap();
    let (file_fallback_dir, _) = unix_fallback_socket_path(file_temp.path(), &base_name);
    std::fs::write(file_fallback_dir, b"file").unwrap();
    let (file_tx, _file_rx) = mpsc::channel();
    assert!(acquire_in_with_unix_env(
        &deep_state_dir,
        &[],
        Sender::new(file_tx),
        IPC_READ_TIMEOUT,
        UnixSocketEnv {
            runtime_dir: None,
            temp_root: file_temp.path(),
            expected_uid: uid,
        },
    )
    .is_err());

    // 4. Foreign ownership aborts setup with PermissionDenied without modifying permissions or files.
    let foreign_temp = tempfile::tempdir().unwrap();
    let (foreign_dir, foreign_sock) = unix_fallback_socket_path(foreign_temp.path(), &base_name);
    std::fs::create_dir(&foreign_dir).unwrap();
    std::fs::write(&foreign_sock, b"foreign").unwrap();
    std::fs::set_permissions(&foreign_dir, std::fs::Permissions::from_mode(0o750)).unwrap();
    let (foreign_tx, _foreign_rx) = mpsc::channel();
    let foreign_err = match acquire_in_with_unix_env(
        &deep_state_dir,
        &[],
        Sender::new(foreign_tx),
        IPC_READ_TIMEOUT,
        UnixSocketEnv {
            runtime_dir: None,
            temp_root: foreign_temp.path(),
            expected_uid: other_uid,
        },
    ) {
        Ok(_) => panic!("foreign owner fallback must fail"),
        Err(error) => error,
    };
    assert_eq!(foreign_err.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(
        std::fs::metadata(&foreign_dir)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o750
    );
    assert_eq!(std::fs::read(&foreign_sock).unwrap(), b"foreign");

    // 5. Permission failure creating fallback directory aborts setup.
    if uid != 0 {
        let readonly_temp = tempfile::tempdir().unwrap();
        let unwritable_root = readonly_temp.path().join("readonly");
        std::fs::create_dir(&unwritable_root).unwrap();
        std::fs::set_permissions(&unwritable_root, std::fs::Permissions::from_mode(0o500)).unwrap();
        let (perm_tx, _perm_rx) = mpsc::channel();
        assert!(acquire_in_with_unix_env(
            &deep_state_dir,
            &[],
            Sender::new(perm_tx),
            IPC_READ_TIMEOUT,
            UnixSocketEnv {
                runtime_dir: None,
                temp_root: &unwritable_root,
                expected_uid: uid,
            },
        )
        .is_err());
        std::fs::set_permissions(&unwritable_root, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
}
