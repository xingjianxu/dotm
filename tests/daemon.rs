#[path = "support/workspace.rs"]
mod test_workspace;

#[path = "support/state.rs"]
mod test_state;

#[path = "support/age_fixture.rs"]
mod age_fixture;

use std::fs;
use std::fs::Permissions;
use std::io::{self, Cursor, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use age::secrecy::SecretString;
use dotm::config::ConfigPaths;
use dotm::daemon::import::{EntryKind, FileStamp, Request as ImportRequest, Scan};
use dotm::daemon::protocol::{
    BuildImageIdentitySource, BuildImageRequest, Envelope, ErrorKindWire, ErrorPayload, FrameTag,
    PROTOCOL_VERSION, Request, TargetRequest, read_frame, recv_fd, send_fd, write_error,
    write_frame,
};
use dotm::daemon::{AuthPolicy, Client, Server, ServerConfig};
use dotm::secrets;
use dotm::state::StatePaths;
use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::unistd::geteuid;
use sha2::{Digest, Sha256};
use std::os::fd::AsFd;
use tempfile::TempDir;

struct RunningServer {
    socket_path: std::path::PathBuf,
    shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<thread::JoinHandle<io::Result<()>>>,
}

impl RunningServer {
    fn start(dir: &Path, config: ServerConfig) -> Self {
        let socket_path = dir.join("dotm.sock");
        let listener = UnixListener::bind(&socket_path).expect("bind test daemon socket");
        let server = Server::new(config);
        let shutdown = server.shutdown_handle();
        let handle = thread::spawn(move || server.serve(listener));
        Self {
            socket_path,
            shutdown,
            handle: Some(handle),
        }
    }

    fn connect(&self) -> Client {
        Client::connect_to(&self.socket_path, Some(geteuid().as_raw()))
            .expect("connect to test daemon")
            .expect("test daemon should be reachable")
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn generate_test_identity(dir: &Path) -> (std::path::PathBuf, String) {
    let path = dir.join("keys.txt");
    let recipient = age_fixture::native_identity(&path);
    (path, recipient)
}

fn test_config() -> ServerConfig {
    ServerConfig {
        auth: AuthPolicy::SameUid(geteuid().as_raw()),
        idle_timeout: None,
        executable: None,
        identity_path: None,
        machine_config: None,
        state_paths: None,
        build_image_stage_root: None,
        inherit_env: false,
    }
}

#[test]
fn import_socket_streams_source_and_protects_the_system_identity() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("source");
    let bytes: Vec<u8> = (0..220_000).map(|index| (index % 251) as u8).collect();
    fs::write(&path, &bytes).unwrap();

    let identity = temp.path().join("system-identity");
    fs::write(&identity, b"synthetic identity file").unwrap();
    let mut config = test_config();
    config.identity_path = Some(identity.clone());
    let server = RunningServer::start(temp.path(), config);

    let stamp = |path: &Path| -> FileStamp {
        let mut response = Vec::new();
        server
            .connect()
            .import_read(
                ImportRequest::Inventory {
                    path: path.to_str().unwrap().to_owned(),
                    prefix: Default::default(),
                    exclude: Vec::new(),
                    check_directory: false,
                },
                &mut response,
            )
            .unwrap();
        let scan: Scan = serde_json::from_slice(&response).unwrap();
        let [entry] = scan.entries.as_slice() else {
            panic!("expected one import source");
        };
        let EntryKind::File { stamp } = &entry.kind else {
            panic!("expected a regular import source");
        };
        stamp.clone()
    };

    let source_path = path.to_str().unwrap().to_owned();
    let original = stamp(&path);
    let mut output = Vec::new();
    server
        .connect()
        .import_read(
            ImportRequest::Read {
                path: source_path.clone(),
                stamp: original.clone(),
            },
            &mut output,
        )
        .unwrap();
    assert_eq!(output, bytes);

    fs::rename(&path, temp.path().join("previous-source")).unwrap();
    fs::write(&path, b"replacement bytes").unwrap();
    output.clear();
    assert!(
        server
            .connect()
            .import_read(
                ImportRequest::Read {
                    path: source_path,
                    stamp: original,
                },
                &mut output,
            )
            .is_err()
    );
    assert!(output.is_empty());

    let error = server
        .connect()
        .import_read(
            ImportRequest::Read {
                path: identity.to_str().unwrap().to_owned(),
                stamp: stamp(&identity),
            },
            &mut output,
        )
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(output.is_empty());
}

#[test]
fn import_socket_inventory_accepts_large_exclusion_lists() {
    let temp = TempDir::new().unwrap();
    let source = temp.path().join("source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("keep"), b"kept").unwrap();
    fs::write(source.join("omit"), b"omitted").unwrap();
    let server = RunningServer::start(temp.path(), test_config());

    let mut exclude: Vec<_> = (0..2500)
        .map(|entry| format!("unused-exclusion-pattern-number-{entry:04}"))
        .collect();
    exclude.push("omit".to_owned());
    let request = ImportRequest::Inventory {
        path: source.to_str().unwrap().to_owned(),
        prefix: Default::default(),
        exclude,
        check_directory: true,
    };
    assert!(serde_json::to_vec(&request).unwrap().len() > 64 * 1024);

    let mut response = Vec::new();
    server
        .connect()
        .import_read(request, &mut response)
        .unwrap();
    let scan: Scan = serde_json::from_slice(&response).unwrap();
    assert!(scan.directory);
    assert_eq!(scan.excluded, ["omit"]);
    assert_eq!(
        scan.entries
            .iter()
            .map(|entry| entry.relative.as_str())
            .collect::<Vec<_>>(),
        ["", "keep"]
    );
}

#[test]
fn decrypt_streams_small_and_large_ciphertexts_and_checks_recipient() {
    let temp = TempDir::new().unwrap();
    let (identity_path, recipient) = generate_test_identity(temp.path());
    let mut config = test_config();
    config.identity_path = Some(identity_path);
    let server = RunningServer::start(temp.path(), config);

    let small_plain = b"hello dotm daemon secret\n";
    let small_cipher = age_fixture::encrypt_for_recipient(&recipient, small_plain);
    let decrypted = server
        .connect()
        .decrypt_bytes(&small_cipher, Some(&recipient))
        .expect("decrypt small secret");
    assert_eq!(decrypted.as_slice(), small_plain);

    // Multi-chunk streaming (> 192 KiB)
    let large_plain: Vec<u8> = (0..220_000).map(|i| (i % 251) as u8).collect();
    let large_cipher = age_fixture::encrypt_for_recipient(&recipient, &large_plain);
    let mut streamed = Vec::new();
    server
        .connect()
        .decrypt(Cursor::new(large_cipher), None, &mut streamed)
        .expect("decrypt large secret");
    assert_eq!(streamed, large_plain);

    // Mismatched expected recipient must fail.
    let (_, other_recipient) = generate_test_identity(&temp.path().join("other").tap_mkdir());
    let mismatch = server
        .connect()
        .decrypt_bytes(&small_cipher, Some(&other_recipient))
        .unwrap_err();
    assert!(
        mismatch.to_string().contains("does not match"),
        "unexpected mismatch error: {mismatch}"
    );

    // Corrupted ciphertext must fail cleanly.
    let bad = server
        .connect()
        .decrypt_bytes(b"not an age ciphertext", None)
        .unwrap_err();
    assert_ne!(bad.kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn decrypt_early_broken_pipe_does_not_deadlock() {
    struct FailAfterFirstWrite(bool);

    impl Write for FailAfterFirstWrite {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if !self.0 {
                self.0 = true;
                Ok(buf.len())
            } else {
                Err(io::Error::from(io::ErrorKind::BrokenPipe))
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let temp = TempDir::new().unwrap();
    let (identity_path, recipient) = generate_test_identity(temp.path());
    let mut config = test_config();
    config.identity_path = Some(identity_path);
    let server = RunningServer::start(temp.path(), config);

    // 1.5 MiB plaintext exceeds typical Unix socket buffer sizes so missing
    // socket shutdown on early output error would deadlock permanently.
    let huge_plain: Vec<u8> = (0..1_500_000).map(|i| (i % 251) as u8).collect();
    let huge_cipher = age_fixture::encrypt_for_recipient(&recipient, &huge_plain);
    let started = Instant::now();
    let err = server
        .connect()
        .decrypt(
            Cursor::new(huge_cipher),
            Some(&recipient),
            FailAfterFirstWrite(false),
        )
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "decrypt took too long on broken pipe"
    );

    // Server must remain responsive after client aborted mid-stream.
    server
        .connect()
        .check_identity(&recipient)
        .expect("server should remain healthy after broken pipe");
}

#[test]
fn check_and_seal_identity_with_passphrase() {
    let temp = TempDir::new().unwrap();
    let (identity_path, recipient) = generate_test_identity(temp.path());
    let mut config = test_config();
    config.identity_path = Some(identity_path);
    let server = RunningServer::start(temp.path(), config);

    server
        .connect()
        .check_identity(&recipient)
        .expect("matching recipient should succeed");

    let (_, other_recipient) = generate_test_identity(&temp.path().join("other").tap_mkdir());
    assert!(server.connect().check_identity(&other_recipient).is_err());

    let empty = SecretString::from("");
    let err = server
        .connect()
        .seal_identity(&recipient, &empty)
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

    let passphrase = SecretString::from("correct horse battery staple");
    let sealed = server
        .connect()
        .seal_identity(&recipient, &passphrase)
        .expect("seal identity");

    // Verify the sealed output decrypts with the passphrase back to the exact identity.
    let decryptor = age::Decryptor::new_buffered(sealed.as_slice()).expect("valid age header");
    assert!(decryptor.is_scrypt());
    let scrypt = age::scrypt::Identity::new(passphrase);
    let mut raw = Vec::new();
    io::Read::read_to_end(
        &mut decryptor
            .decrypt(std::iter::once(&scrypt as &dyn age::Identity))
            .unwrap(),
        &mut raw,
    )
    .unwrap();
    let parsed = secrets::read_identity(&raw).expect("valid native age identity");
    assert_eq!(parsed.recipient, recipient);
}

#[test]
fn config_update_writes_machine_keys_and_preserves_exit_codes() {
    let temp = TempDir::new().unwrap();
    let machine_config = temp.path().join("etc/dotm/.current/config.toml");
    fs::create_dir_all(temp.path().join("var/lib/dotm")).unwrap();
    fs::create_dir_all(temp.path().join("run/dotm")).unwrap();
    let state_paths = StatePaths {
        database: temp.path().join("var/lib/dotm/state.db"),
        apply_lock: temp.path().join("run/dotm/apply.lock"),
    };
    fs::write(&state_paths.apply_lock, b"").unwrap();
    let mut config = test_config();
    config.machine_config = Some(machine_config.clone());
    config.state_paths = Some(state_paths.clone());
    let server = RunningServer::start(temp.path(), config);

    server
        .connect()
        .config_update("host", Some("lab"))
        .expect("set host");
    server
        .connect()
        .config_update("aur_user", Some("builder"))
        .expect("set aur_user");
    let loaded = dotm::config::load_machine(&machine_config).expect("load updated machine config");
    assert_eq!(loaded.host.as_deref(), Some("lab"));
    assert_eq!(loaded.aur_user.as_deref(), Some("builder"));

    server
        .connect()
        .config_update("host", None)
        .expect("unset host");
    let loaded = dotm::config::load_machine(&machine_config).expect("load after unset");
    assert_eq!(loaded.host, None);
    assert_eq!(loaded.aur_user.as_deref(), Some("builder"));

    // User-scoped key must be rejected with exit code 2.
    let user_key_err = server
        .connect()
        .config_update("repo", Some("/tmp/repo"))
        .unwrap_err();
    assert_eq!(user_key_err.exit_code(), 2);

    // Invalid host name must be rejected with exit code 2.
    let invalid_err = server
        .connect()
        .config_update("host", Some("bad/host"))
        .unwrap_err();
    assert_eq!(invalid_err.exit_code(), 2);

    // Binding conflict must preserve exit code 4.
    let connection = rusqlite::Connection::open(&state_paths.database).unwrap();
    connection
        .execute_batch(dotm::state::HOST_BINDING_SCHEMA)
        .unwrap();
    connection
        .execute(
            "INSERT INTO host_binding (singleton, host) VALUES (1, ?)",
            ["prod"],
        )
        .unwrap();
    drop(connection);
    let conflict_err = server
        .connect()
        .config_update("host", Some("lab"))
        .unwrap_err();
    assert_eq!(conflict_err.exit_code(), 4);
    assert!(conflict_err.to_string().contains("主机绑定冲突"));

    // Direct helper verifies machine key filter.
    assert!(ConfigPaths::is_machine_key("host"));
    assert!(ConfigPaths::is_machine_key("aur_user"));
    assert!(!ConfigPaths::is_machine_key("repo"));
}

#[test]
fn target_and_sync_read_proxy_streaming_argv_and_clean_env() {
    const SENTINEL: &str = "DOTM_UNTRUSTED_CALLER_VAR";
    if std::env::var(SENTINEL).as_deref() != Ok("daemon-test-sentinel") {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "target_and_sync_read_proxy_streaming_argv_and_clean_env",
            ])
            .env(SENTINEL, "daemon-test-sentinel")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        return;
    }

    const CLEAN_ENV: &str = "ENV:clean:/usr/local/sbin:/usr/local/bin:/usr/bin:/root:root\n";
    let temp = TempDir::new().unwrap();
    let script = temp.path().join("fake-dotm.sh");
    fs::write(
        &script,
        r#"#!/bin/sh
set -eu
printf 'ARGS:%s\n' "$*"
printf 'ENV:%s:%s:%s:%s\n' "${DOTM_UNTRUSTED_CALLER_VAR-clean}" "$PATH" "$HOME" "$USER"
printf 'WARN:live stderr\n' >&2
case " $* " in
  *" --local-host-probe "*)
    printf '{"binding":"lab"}\n'
    ;;
esac
case " $* " in
  *" --local-withdrawal-preflight "*)
    IFS= read -r first_line || true
    printf 'PREFLIGHT_IN:%s\n' "$first_line"
    printf '{"host":"lab","bundle_sha256":"abc","delete_candidates":[]}\n'
    ;;
esac
while IFS= read -r line; do
  printf 'STDIN:%s\n' "$line"
done
exit 3
"#,
    )
    .unwrap();
    fs::set_permissions(&script, Permissions::from_mode(0o755)).unwrap();

    let mut config = test_config();
    config.executable = Some(script);
    config.inherit_env = false;
    let server = RunningServer::start(temp.path(), config);

    // 1. Streaming proxy_stdio for Target (SSH remote path) ignores icons for JSON.
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = server
        .connect()
        .proxy_stdio(
            Request::Target(TargetRequest {
                apply: true,
                json: true,
                color: None,
                icons: Some("emoji".to_owned()),
                verbose: false,
                output_width: None,
                host_probe: false,
                withdrawal_preflight: false,
            }),
            Cursor::new(b"bundle-payload\n".to_vec()),
            &mut stdout,
            &mut stderr,
        )
        .expect("proxy target");
    assert_eq!(code, 3);
    let out = String::from_utf8(stdout).unwrap();
    let err = String::from_utf8(stderr).unwrap();
    assert!(
        out.contains("ARGS:__target --mode apply --json\n"),
        "out={out}"
    );
    assert!(out.contains(CLEAN_ENV), "out={out}");
    assert!(out.contains("STDIN:bundle-payload\n"), "out={out}");
    assert!(err.contains("WARN:live stderr\n"), "err={err}");

    // 2. Interactive TargetSession (host_probe + withdrawal_preflight).
    let mut session = server
        .connect()
        .start_target(TargetRequest {
            apply: true,
            json: false,
            color: Some("always".to_owned()),
            icons: Some("emoji".to_owned()),
            verbose: true,
            output_width: Some(100),
            host_probe: true,
            withdrawal_preflight: true,
        })
        .expect("start target session");
    let mut session_stderr = Vec::new();
    let args_line = session
        .read_stdout_line(&mut session_stderr)
        .unwrap()
        .unwrap();
    assert!(
        args_line.contains("__target --mode apply --color always --verbose --local-output-width 100 --icons emoji --local-host-probe --local-withdrawal-preflight"),
        "args_line={args_line}"
    );
    let env_line = session
        .read_stdout_line(&mut session_stderr)
        .unwrap()
        .unwrap();
    assert_eq!(env_line, CLEAN_ENV);
    let probe_line = session
        .read_stdout_line(&mut session_stderr)
        .unwrap()
        .unwrap();
    assert_eq!(probe_line, "{\"binding\":\"lab\"}\n");

    session.write_stdin(b"preflight-frame\n").unwrap();
    let preflight_echo = session
        .read_stdout_line(&mut session_stderr)
        .unwrap()
        .unwrap();
    assert_eq!(preflight_echo, "PREFLIGHT_IN:preflight-frame\n");
    let preview_line = session
        .read_stdout_line(&mut session_stderr)
        .unwrap()
        .unwrap();
    assert_eq!(
        preview_line,
        "{\"host\":\"lab\",\"bundle_sha256\":\"abc\",\"delete_candidates\":[]}\n"
    );

    let mut final_stdout = Vec::new();
    let (exit_code, reported) = session
        .finish(
            Some(b"final-apply-frame\n".to_vec()),
            &mut final_stdout,
            &mut session_stderr,
        )
        .unwrap();
    assert_eq!(exit_code, 3);
    assert!(reported);
    assert_eq!(
        String::from_utf8(final_stdout).unwrap(),
        "STDIN:final-apply-frame\n"
    );

    // 3. SyncRead with --host-probe.
    let mut sync_out = Vec::new();
    let mut sync_err = Vec::new();
    let sync_code = server
        .connect()
        .proxy_stdio(
            Request::SyncRead { host_probe: true },
            io::empty(),
            &mut sync_out,
            &mut sync_err,
        )
        .expect("proxy sync read");
    assert_eq!(sync_code, 3);
    let sync_out = String::from_utf8(sync_out).unwrap();
    assert!(
        sync_out.contains("ARGS:__sync-read --host-probe\n"),
        "sync_out={sync_out}"
    );
    assert!(sync_out.contains(CLEAN_ENV), "sync_out={sync_out}");
}

#[test]
fn rejects_unauthorized_peers_spoofed_server_and_invalid_requests() {
    let temp = TempDir::new().unwrap();

    // 1. Server rejects unauthorized peer (DenyAll policy).
    let mut denied_config = test_config();
    denied_config.auth = AuthPolicy::DenyAll;
    let denied_server =
        RunningServer::start(&temp.path().join("denied").tap_mkdir(), denied_config);
    let err = denied_server
        .connect()
        .check_identity("age1example")
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

    // 2. Client refuses daemon socket owned by an unexpected UID.
    let ok_dir = temp.path().join("ok").tap_mkdir();
    let ok_server = RunningServer::start(&ok_dir, test_config());
    let wrong_uid = geteuid().as_raw().wrapping_add(1);
    let spoofed = Client::connect_to(&ok_server.socket_path, Some(wrong_uid)).err();
    assert_eq!(
        spoofed.map(|e| e.kind()),
        Some(io::ErrorKind::PermissionDenied)
    );

    // 3. Server rejects unsupported protocol version and invalid Target flags.
    let mut raw = UnixStream::connect(&ok_server.socket_path).unwrap();
    let bad_version = serde_json::to_vec(&Envelope {
        version: PROTOCOL_VERSION + 1,
        request: Request::SyncRead { host_probe: false },
    })
    .unwrap();
    write_frame(&mut raw, FrameTag::Request, &bad_version).unwrap();
    let (tag, payload) = read_frame(&mut raw).unwrap().unwrap();
    assert_eq!(tag, FrameTag::Error);
    assert!(String::from_utf8_lossy(&payload).contains("unsupported daemon protocol version"));

    let mut bad_out = Vec::new();
    let mut bad_err = Vec::new();
    let bad_color = ok_server
        .connect()
        .proxy_stdio(
            Request::Target(TargetRequest {
                apply: false,
                json: false,
                color: Some("purple".to_owned()),
                icons: None,
                verbose: false,
                output_width: None,
                host_probe: false,
                withdrawal_preflight: false,
            }),
            io::empty(),
            &mut bad_out,
            &mut bad_err,
        )
        .unwrap_err();
    assert_eq!(bad_color.kind(), io::ErrorKind::InvalidInput);

    let bad_icons = ok_server
        .connect()
        .proxy_stdio(
            Request::Target(TargetRequest {
                apply: false,
                json: false,
                color: None,
                icons: Some("rainbow".to_owned()),
                verbose: false,
                output_width: None,
                host_probe: false,
                withdrawal_preflight: false,
            }),
            io::empty(),
            &mut bad_out,
            &mut bad_err,
        )
        .unwrap_err();
    assert_eq!(bad_icons.kind(), io::ErrorKind::InvalidInput);

    let zero_width = ok_server
        .connect()
        .proxy_stdio(
            Request::Target(TargetRequest {
                apply: false,
                json: false,
                color: None,
                icons: None,
                verbose: false,
                output_width: Some(0),
                host_probe: false,
                withdrawal_preflight: false,
            }),
            io::empty(),
            &mut bad_out,
            &mut bad_err,
        )
        .unwrap_err();
    assert_eq!(zero_width.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn server_exits_after_idle_timeout() {
    let temp = TempDir::new().unwrap();
    let socket_path = temp.path().join("idle.sock");
    let listener = UnixListener::bind(&socket_path).unwrap();

    let mut config = test_config();
    let (identity, recipient) = generate_test_identity(temp.path());
    config.identity_path = Some(identity);
    config.idle_timeout = Some(Duration::from_millis(150));
    let server = Server::new(config);
    let started = Instant::now();
    let handle = thread::spawn(move || server.serve(listener));

    // Confirm a request works before idle exit.
    let client = Client::connect_to(&socket_path, Some(geteuid().as_raw()))
        .unwrap()
        .unwrap();
    client.check_identity(&recipient).unwrap();

    handle
        .join()
        .expect("server thread panicked")
        .expect("server should exit cleanly on idle timeout");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn cli_daemon_commands_require_root() {
    if geteuid().is_root() {
        return;
    }
    let temp = TempDir::new().unwrap();
    for args in [
        vec!["__daemon"],
        vec!["__reload-daemon"],
        vec!["__build-image", "--output", "/tmp/unused.raw"],
        vec!["__disk-provision"],
    ] {
        let output = test_workspace::dotm(temp.path())
            .args(&args)
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "expected {args:?} to fail when non-root"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("requires root") || stderr.contains("需要 root"),
            "unexpected stderr for {args:?}: {stderr}"
        );
    }
}

#[test]
fn disk_provision_session_preserves_the_worker_after_confirmed_disconnect() {
    let temp = TempDir::new().unwrap();
    let executable = temp.path().join("disk-worker.py");
    let release = temp.path().join("release");
    let completed = temp.path().join("completed");
    fs::write(
        &executable,
        format!(
            r#"#!/usr/bin/env python3
import pathlib, struct, sys, time

assert sys.argv[1:] == ['__disk-provision']

def read_frame():
    header = sys.stdin.buffer.read(5)
    if not header:
        return None
    tag, size = struct.unpack('>BI', header)
    return tag, sys.stdin.buffer.read(size)

def send(tag, payload):
    sys.stdout.buffer.write(struct.pack('>BI', tag, len(payload)) + payload)
    sys.stdout.buffer.flush()

assert read_frame() == ({layout}, b'disk layout')
send({output}, b'preview')
send({confirmation}, b'/dev/mock')
decision = read_frame()
if decision is None:
    sys.exit(0)
assert decision == ({decision}, b'\x01')
send({output}, b'confirmed')

release = pathlib.Path({release:?})
for _ in range(100):
    if release.exists():
        pathlib.Path({completed:?}).touch()
        break
    time.sleep(0.05)
else:
    raise RuntimeError('test did not release the worker')
"#,
            layout = FrameTag::DiskLayout as u8,
            output = FrameTag::StdoutData as u8,
            confirmation = FrameTag::DiskConfirmation as u8,
            decision = FrameTag::DiskDecision as u8,
        ),
    )
    .unwrap();
    fs::set_permissions(&executable, Permissions::from_mode(0o755)).unwrap();

    let mut config = test_config();
    config.executable = Some(executable);
    config.inherit_env = true;
    let server = RunningServer::start(temp.path(), config);
    let connect = || {
        let mut stream = server.connect().start_disk_provision().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write_frame(&mut stream, FrameTag::DiskLayout, b"disk layout").unwrap();
        assert_eq!(
            read_frame(&mut stream).unwrap(),
            Some((FrameTag::StdoutData, b"preview".to_vec()))
        );
        assert_eq!(
            read_frame(&mut stream).unwrap(),
            Some((FrameTag::DiskConfirmation, b"/dev/mock".to_vec()))
        );
        stream
    };

    let mut canceled = connect();
    canceled.shutdown(std::net::Shutdown::Write).unwrap();
    assert_eq!(read_frame(&mut canceled).unwrap(), None);
    assert!(!completed.exists());

    let mut confirmed = connect();
    write_frame(&mut confirmed, FrameTag::DiskDecision, &[1]).unwrap();
    assert_eq!(
        read_frame(&mut confirmed).unwrap(),
        Some((FrameTag::StdoutData, b"confirmed".to_vec()))
    );
    drop(confirmed);
    fs::write(&release, []).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !completed.exists() {
        assert!(
            Instant::now() < deadline,
            "confirmed worker did not complete"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn protocol_scm_rights_transfers_readonly_fd_with_cloexec() {
    let temp = TempDir::new().unwrap();
    let file_path = temp.path().join("payload.bin");
    fs::write(&file_path, b"dotm-scm-rights-payload").unwrap();
    let file = fs::File::open(&file_path).unwrap();

    let (sender, receiver) = UnixStream::pair().unwrap();
    send_fd(&sender, file.as_fd()).expect("send fd");
    drop(file);
    fs::remove_file(&file_path).unwrap();

    let received = recv_fd(&receiver).expect("recv fd");
    let flags = FdFlag::from_bits_truncate(fcntl(&received, FcntlArg::F_GETFD).unwrap());
    assert!(flags.contains(FdFlag::FD_CLOEXEC));

    let mut received_file = fs::File::from(received);
    let mut content = Vec::new();
    io::Read::read_to_end(&mut received_file, &mut content).unwrap();
    assert_eq!(content, b"dotm-scm-rights-payload");
}

#[test]
fn build_image_fd_transfer_and_stage_cleanup() {
    let temp = TempDir::new().unwrap();
    let stage_root = temp.path().join("stage-root").tap_mkdir();
    let mock_bin = temp.path().join("mock-dotm.py");
    let received_payload = temp.path().join("received.bin");
    let mock_image_bytes = b"mock-raw-disk-image-bytes-0123456789";

    fs::write(
        &mock_bin,
        format!(
            r#"#!/usr/bin/env python3
import json, os, struct, sys

assert sys.argv[1] == "__build-image"
assert sys.argv[2] == "--output"
output_path = sys.argv[3]

req_len = struct.unpack(">I", sys.stdin.buffer.read(4))[0]
req = json.loads(sys.stdin.buffer.read(req_len))
assert req["host"] == "lab"
assert req["identity_source"] == "system"
payload = sys.stdin.buffer.read()
open({received_payload:?}, "wb").write(payload)

sys.stderr.write("mock build progress\n")
sys.stderr.flush()

with open(output_path, "wb") as f:
    f.write(bytes({mock_image_bytes:?}))
os.chmod(output_path, 0o600)

summary = {{"schema": 1, "total_mib": 128, "repart_files": ["20-root.conf"]}}
sys.stdout.write(json.dumps(summary) + "\n")
sys.stdout.flush()
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&mock_bin, Permissions::from_mode(0o755)).unwrap();

    let mut config = test_config();
    config.executable = Some(mock_bin);
    config.build_image_stage_root = Some(stage_root.clone());
    config.inherit_env = true;
    let server = RunningServer::start(temp.path(), config);

    let request = BuildImageRequest {
        host: "lab".to_owned(),
        channel: "latest".to_owned(),
        cli_mirror: None,
        host_mirror: None,
        bundle_sha256: "a".repeat(64),
        age_recipient: Some("age1example".to_owned()),
        identity_source: BuildImageIdentitySource::System,
        has_initial_password: false,
    };
    let mut stderr = Vec::new();
    let (ready, mut image_file) = server
        .connect()
        .build_image(request, io::Cursor::new(b"hello-build-stream"), &mut stderr)
        .unwrap_or_else(|err| {
            panic!(
                "build_image via daemon failed: {err}; stderr={}",
                String::from_utf8_lossy(&stderr)
            )
        });

    assert_eq!(String::from_utf8_lossy(&stderr), "mock build progress\n");
    assert_eq!(fs::read(&received_payload).unwrap(), b"hello-build-stream");
    assert_eq!(ready.summary["total_mib"], 128);
    assert_eq!(ready.size_bytes, mock_image_bytes.len() as u64);
    let expected_sha = format!("{:x}", Sha256::digest(mock_image_bytes));
    assert_eq!(ready.sha256, expected_sha);

    // Stage directory must already be removed before the client even finishes reading the FD.
    let remaining: Vec<_> = fs::read_dir(&stage_root)
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert!(
        remaining.is_empty(),
        "expected stage directory to be deleted immediately, remaining: {remaining:?}"
    );

    let mut content = Vec::new();
    io::Read::read_to_end(&mut image_file, &mut content).unwrap();
    assert_eq!(content, mock_image_bytes);
}

#[test]
fn build_image_disconnect_terminates_child_and_cleans_stage() {
    let temp = TempDir::new().unwrap();
    let stage_root = temp.path().join("stage-root").tap_mkdir();
    let ready_marker = temp.path().join("child.ready");
    let sigterm_marker = temp.path().join("child.sigterm");
    let mock_bin = temp.path().join("mock-dotm-hang.py");

    fs::write(
        &mock_bin,
        format!(
            r#"#!/usr/bin/env python3
import pathlib, signal, sys, time

def on_term(_sig, _frame):
    pathlib.Path({sigterm_marker:?}).write_text("terminated\n")
    sys.exit(143)

signal.signal(signal.SIGTERM, on_term)
_ = sys.stdin.buffer.read()
pathlib.Path({ready_marker:?}).write_text("ready\n")
while True:
    time.sleep(0.05)
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&mock_bin, Permissions::from_mode(0o755)).unwrap();

    let mut config = test_config();
    config.executable = Some(mock_bin);
    config.build_image_stage_root = Some(stage_root.clone());
    config.inherit_env = true;
    let server = RunningServer::start(temp.path(), config);

    let mut stream = UnixStream::connect(&server.socket_path).unwrap();
    let request = BuildImageRequest {
        host: "lab".to_owned(),
        channel: "latest".to_owned(),
        cli_mirror: None,
        host_mirror: None,
        bundle_sha256: "b".repeat(64),
        age_recipient: None,
        identity_source: BuildImageIdentitySource::None,
        has_initial_password: false,
    };
    let envelope = Envelope {
        version: PROTOCOL_VERSION,
        request: Request::BuildImage(request),
    };
    write_frame(
        &mut stream,
        FrameTag::Request,
        &serde_json::to_vec(&envelope).unwrap(),
    )
    .unwrap();
    write_frame(&mut stream, FrameTag::StdinEof, &[]).unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready_marker.exists() {
        assert!(Instant::now() < deadline, "mock child never became ready");
        thread::sleep(Duration::from_millis(20));
    }

    // Disconnect client abruptly.
    drop(stream);

    let term_deadline = Instant::now() + Duration::from_secs(10);
    while !sigterm_marker.exists() {
        assert!(
            Instant::now() < term_deadline,
            "daemon did not send SIGTERM on client disconnect"
        );
        thread::sleep(Duration::from_millis(20));
    }

    let cleanup_deadline = Instant::now() + Duration::from_secs(5);
    while fs::read_dir(&stage_root).unwrap().next().is_some() {
        assert!(
            Instant::now() < cleanup_deadline,
            "daemon did not clean stage directory after abort"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn build_image_legacy_daemon_error_hint() {
    let temp = TempDir::new().unwrap();
    let socket_path = temp.path().join("legacy.sock");
    let listener = UnixListener::bind(&socket_path).unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_frame(&mut stream).unwrap();
        write_error(
            &mut stream,
            &ErrorPayload {
                kind: ErrorKindWire::InvalidData,
                message: "invalid daemon request: unknown variant `build_image`, expected one of `target`, `sync_read`".to_owned(),
                exit_code: None,
            },
        )
        .unwrap();
    });

    let client = Client::connect_to(&socket_path, Some(geteuid().as_raw()))
        .unwrap()
        .unwrap();
    let request = BuildImageRequest {
        host: "lab".to_owned(),
        channel: "latest".to_owned(),
        cli_mirror: None,
        host_mirror: None,
        bundle_sha256: "c".repeat(64),
        age_recipient: None,
        identity_source: BuildImageIdentitySource::None,
        has_initial_password: false,
    };
    let err = client
        .build_image(request, io::empty(), &mut io::sink())
        .unwrap_err();
    handle.join().unwrap();
    assert_eq!(err.kind(), io::ErrorKind::Unsupported);
    assert!(
        err.to_string().contains("dotm.service 版本过旧"),
        "unexpected error: {err}"
    );
}

trait TapMkdir {
    fn tap_mkdir(self) -> std::path::PathBuf;
}

impl TapMkdir for std::path::PathBuf {
    fn tap_mkdir(self) -> std::path::PathBuf {
        fs::create_dir_all(&self).unwrap();
        self
    }
}

fn start_inspect_server(
    temp: &TempDir,
    paths: &StatePaths,
    machine: Option<&Path>,
    identity: Option<&Path>,
) -> RunningServer {
    let mut config = test_config();
    config.state_paths = Some(paths.clone());
    config.machine_config = Some(
        machine
            .map(Path::to_owned)
            .unwrap_or_else(|| temp.path().join("missing.toml")),
    );
    config.identity_path = Some(
        identity
            .map(Path::to_owned)
            .unwrap_or_else(|| temp.path().join("missing.age")),
    );
    RunningServer::start(temp.path(), config)
}

fn status_request() -> dotm::target::inspect::InspectRequest {
    dotm::target::inspect::InspectRequest {
        mode: dotm::target::inspect::InspectMode::Status,
        history_limit: 5,
        verbose: true,
        expected_recipient: None,
        identity_required: false,
    }
}

#[test]
fn inspect_socket_handles_empty_and_active_state_without_creating_files() {
    use dotm::target::inspect::InspectResponse;

    let temp = TempDir::new().unwrap();
    let paths = test_state::paths(temp.path());
    let server = start_inspect_server(&temp, &paths, None, None);
    let request = status_request();
    let InspectResponse::Status(report) = server.connect().inspect(&request).unwrap() else {
        panic!("expected status report");
    };
    assert_eq!(report.exit_code, 0);
    assert_eq!(report.state.initialized, Some(false));
    assert!(!paths.database.exists());
    assert!(!paths.apply_lock.exists());

    let lock = fs::File::create(&paths.apply_lock).unwrap();
    lock.lock().unwrap();
    let InspectResponse::Status(report) = server.connect().inspect(&request).unwrap() else {
        panic!("expected status report");
    };
    assert_eq!(report.exit_code, 3);
    assert_eq!(report.state.initialized, None);
    assert!(report.state.apply_in_progress);
    assert!(!paths.database.exists());
}

#[test]
fn inspect_socket_reports_history_and_pending_counts_with_protected_fields_hidden() {
    use dotm::target::inspect::InspectResponse;
    use rusqlite::{Connection, params};

    let temp = TempDir::new().unwrap();
    let paths = test_state::paths(temp.path());
    fs::File::create(&paths.apply_lock).unwrap();
    Connection::open(&paths.database).unwrap();
    let write_lock = paths.lock_apply().unwrap();
    paths.initialize_database(&write_lock).unwrap();
    let connection = Connection::open(&paths.database).unwrap();
    connection
        .execute("INSERT INTO host_binding VALUES (1, 'lab')", [])
        .unwrap();
    connection.execute(
        "INSERT INTO apply_runs (id, host, workspace_id, workspace_fingerprint, bundle_sha256, status, finished_at)
         VALUES (1, 'lab', ?1, ?2, ?3, 'succeeded', CURRENT_TIMESTAMP),
                (2, 'lab', ?1, ?2, ?4, 'running', NULL)",
        params!["a".repeat(64), "b".repeat(64), "c".repeat(64), "d".repeat(64)],
    ).unwrap();
    connection.execute_batch(
        "INSERT INTO last_success SELECT 1, id, workspace_id, bundle_sha256, finished_at FROM apply_runs WHERE id = 1;
         UPDATE apply_runs SET error = 'private stderr evidence' WHERE id = 2;
         INSERT INTO managed_resources VALUES ('/etc/public.conf', 'file'), ('/etc/protected-dotm-fixture', 'file');
         INSERT INTO sensitive_paths VALUES ('/etc/protected-dotm-fixture', 'private recipient metadata');
         INSERT INTO pending_withdrawals VALUES ('/etc/public.conf'), ('/etc/protected-dotm-fixture');
         INSERT INTO apply_run_resources VALUES (2, '/etc/protected-dotm-fixture', 'file', 'failed', 'private command evidence');
         INSERT INTO pending_actions VALUES ('private source evidence', 'root', 'restart', '/etc/public.conf', 'running');
         INSERT INTO apply_run_actions VALUES (2, 'root', 'restart', '[]', '[\"/etc/public.conf\"]', 'running', NULL);
         INSERT INTO action_write_intents VALUES ('/etc/protected-dotm-fixture', 2, 'private inode evidence');
         INSERT INTO action_watches VALUES (2, 'private source evidence', 'root', 'secret-action', '/etc/protected-dotm-fixture');",
    ).unwrap();
    drop(connection);
    let before = fs::read(&paths.database).unwrap();
    let server = start_inspect_server(&temp, &paths, None, None);
    let InspectResponse::Status(active) = server.connect().inspect(&status_request()).unwrap()
    else {
        panic!("expected status report");
    };
    assert_eq!(active.exit_code, 3);
    assert!(active.state.apply_in_progress);
    assert!(active.latest_run.is_none());
    assert!(active.pending.action_details.is_empty());
    drop(write_lock);
    let InspectResponse::Status(report) = server.connect().inspect(&status_request()).unwrap()
    else {
        panic!("expected status report");
    };
    assert_eq!(report.exit_code, 0);
    assert_eq!(report.binding.bound_host.as_deref(), Some("lab"));
    assert_eq!(report.last_success.as_ref().unwrap().run_id, 1);
    assert_eq!(report.latest_run.as_ref().unwrap().status, "interrupted");
    assert_eq!(
        report
            .history
            .iter()
            .map(|run| run.run_id)
            .collect::<Vec<_>>(),
        [2, 1]
    );
    assert_eq!(report.pending.withdrawals, 2);
    assert_eq!(report.pending.actions, 2);
    assert_eq!(report.pending.incomplete_intents, 1);
    assert!(!report.state.apply_in_progress);
    let actions = &report.pending.action_details;
    assert_eq!(actions.len(), 2);
    assert_eq!(
        actions
            .iter()
            .find(|action| !action.watched.sensitive)
            .unwrap()
            .status,
        "unknown",
    );
    assert_eq!(
        actions
            .iter()
            .find(|action| action.watched.sensitive)
            .unwrap()
            .status,
        "pending",
    );
    assert_eq!(report.latest_failures.len(), 2);
    let action = report
        .latest_failures
        .iter()
        .find(|failure| failure.category == "action")
        .unwrap();
    assert_eq!(action.name.as_deref(), Some("restart"));
    assert_eq!(action.status, "unknown");
    assert!(
        report
            .latest_failures
            .iter()
            .find(|failure| failure.category == "resource")
            .unwrap()
            .resource
            .as_ref()
            .unwrap()
            .sensitive
    );
    let json = serde_json::to_string(&report).unwrap();
    assert!(json.contains("/etc/public.conf"));
    for protected in [
        "/etc/protected-dotm-fixture",
        "private stderr evidence",
        "private command evidence",
        "private source evidence",
        "private inode evidence",
        "private recipient metadata",
        "secret-action",
    ] {
        assert!(
            !json.contains(protected),
            "privileged report contains a protected field"
        );
    }
    assert_eq!(fs::read(&paths.database).unwrap(), before);
    assert!(!temp.path().join("state.db-journal").exists());
}

#[test]
fn inspect_socket_doctor_compares_public_recipients_and_preserves_exit_codes() {
    use dotm::target::inspect::{CheckStatus, InspectMode, InspectRequest, InspectResponse};

    let temp = TempDir::new().unwrap();
    let paths = test_state::paths(temp.path());
    let machine = temp.path().join("machine.toml");
    let (identity, recipient) = generate_test_identity(temp.path());
    let wrong = age::pq::Identity::generate().to_public().to_string();
    let server = start_inspect_server(&temp, &paths, Some(&machine), Some(&identity));
    let request = |expected| InspectRequest {
        mode: InspectMode::Doctor,
        history_limit: 0,
        verbose: false,
        expected_recipient: Some(expected),
        identity_required: true,
    };
    let response = server
        .connect()
        .inspect(&request(recipient.clone()))
        .unwrap();
    let InspectResponse::Doctor(report) = response else {
        panic!("expected doctor report");
    };
    let check = report
        .checks
        .iter()
        .find(|check| check.id == "secrets.identity_match")
        .unwrap();
    assert_eq!(check.status, CheckStatus::Ok);
    assert!(!serde_json::to_string(check).unwrap().contains(&recipient));
    let InspectResponse::Doctor(report) = server.connect().inspect(&request(wrong)).unwrap() else {
        panic!("expected doctor report");
    };
    let check = report
        .checks
        .iter()
        .find(|check| check.id == "secrets.identity_match")
        .unwrap();
    assert_eq!(check.status, CheckStatus::Error);
    assert_eq!(check.exit_code, 4);
    fs::write(machine, "host = [ malformed").unwrap();
    let response = server.connect().inspect(&status_request()).unwrap();
    assert_eq!(response.exit_code(), 2);
    assert_eq!(response.wire_exit_code(), 1);
}

#[test]
fn inspect_socket_rejects_wal_without_creating_shared_memory() {
    use dotm::target::inspect::InspectResponse;
    use rusqlite::Connection;

    let temp = TempDir::new().unwrap();
    let paths = test_state::paths(temp.path());
    fs::File::create(&paths.apply_lock).unwrap();
    let connection = Connection::open(&paths.database).unwrap();
    let mode: String = connection
        .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    connection.execute("CREATE TABLE fixture(id);", []).unwrap();
    drop(connection);
    for name in ["state.db-wal", "state.db-shm"] {
        assert!(!temp.path().join(name).exists());
    }
    let before = fs::read(&paths.database).unwrap();
    let server = start_inspect_server(&temp, &paths, None, None);
    let InspectResponse::Status(report) = server.connect().inspect(&status_request()).unwrap()
    else {
        panic!("expected status report");
    };
    assert_eq!(report.exit_code, 4);
    assert!(report.errors.iter().any(|error| error.contains("WAL")));
    assert_eq!(before, fs::read(&paths.database).unwrap());
    for name in ["state.db-wal", "state.db-shm"] {
        assert!(!temp.path().join(name).exists());
    }
}

#[test]
fn inspect_socket_rejects_wal_sidecars_on_rollback_databases_without_changing_them() {
    use std::os::unix::fs::symlink;

    use dotm::target::inspect::InspectResponse;
    use rusqlite::Connection;

    let temp = TempDir::new().unwrap();
    let paths = test_state::paths(temp.path());
    fs::File::create(&paths.apply_lock).unwrap();
    Connection::open(&paths.database).unwrap();
    {
        let write_lock = paths.lock_apply().unwrap();
        paths.initialize_database(&write_lock).unwrap();
    }
    let login_path = temp.path().join("state.db.login-shells");
    Connection::open(&login_path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE managed_login_shells(name);
             CREATE TABLE login_shell_intents(name);",
        )
        .unwrap();

    let server = start_inspect_server(&temp, &paths, None, None);
    for database in [&paths.database, &login_path] {
        let before = fs::read(database).unwrap();
        assert_eq!(&before[18..20], &[1, 1]);
        let wal = database.with_file_name(format!(
            "{}-wal",
            database.file_name().unwrap().to_string_lossy(),
        ));
        let shm = database.with_file_name(format!(
            "{}-shm",
            database.file_name().unwrap().to_string_lossy(),
        ));
        let residue = [0; 256];
        fs::write(&wal, residue).unwrap();

        let InspectResponse::Status(report) = server.connect().inspect(&status_request()).unwrap()
        else {
            panic!("expected status report");
        };
        assert_eq!(report.exit_code, 4);
        assert!(report.errors.iter().any(|error| error.contains("WAL")));
        assert_eq!(fs::read(&wal).unwrap(), residue);
        assert!(!shm.exists());
        assert_eq!(fs::read(database).unwrap(), before);
        fs::remove_file(&wal).unwrap();

        let missing = temp.path().join("absent-shm-target");
        symlink(&missing, &shm).unwrap();
        let InspectResponse::Status(report) = server.connect().inspect(&status_request()).unwrap()
        else {
            panic!("expected status report");
        };
        assert_eq!(report.exit_code, 4);
        assert!(report.errors.iter().any(|error| error.contains("WAL")));
        assert_eq!(fs::read_link(&shm).unwrap(), missing);
        assert!(!missing.exists());
        assert!(!wal.exists());
        assert_eq!(fs::read(database).unwrap(), before);
        fs::remove_file(&shm).unwrap();
    }
}

#[test]
fn inspect_socket_reports_hot_journal_without_recovery() {
    use dotm::target::inspect::InspectResponse;
    use rusqlite::Connection;

    const INTERRUPT_DB: &str = "DOTM_INSPECT_TEST_INTERRUPT_DATABASE";
    if let Some(path) = std::env::var_os(INTERRUPT_DB) {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "PRAGMA cache_size = 3;
             PRAGMA cache_spill = ON;
             PRAGMA synchronous = FULL;
             BEGIN IMMEDIATE;
             UPDATE fixture SET data = randomblob(4080)",
        )
        .unwrap();
        // Deliberately bypass the database destructor in this disposable child.
        std::process::exit(0);
    }

    let temp = TempDir::new().unwrap();
    let paths = test_state::paths(temp.path());
    fs::File::create(&paths.apply_lock).unwrap();
    let connection = Connection::open(&paths.database).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE fixture (data BLOB);
             WITH RECURSIVE rows(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM rows WHERE n < 100)
             INSERT INTO fixture SELECT zeroblob(4080) FROM rows;",
        )
        .unwrap();
    drop(connection);
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "inspect_socket_reports_hot_journal_without_recovery",
        ])
        .env(INTERRUPT_DB, &paths.database)
        .output()
        .unwrap();
    assert!(output.status.success());
    let journal = temp.path().join("state.db-journal");
    let database_before = fs::read(&paths.database).unwrap();
    let journal_before = fs::read(&journal).unwrap();
    let server = start_inspect_server(&temp, &paths, None, None);
    let InspectResponse::Status(report) = server.connect().inspect(&status_request()).unwrap()
    else {
        panic!("expected status report");
    };
    assert_eq!(report.exit_code, 4);
    assert!(report.state.journal_recovery_needed, "{:?}", report.errors);
    assert_eq!(database_before, fs::read(&paths.database).unwrap());
    assert_eq!(journal_before, fs::read(&journal).unwrap());
}
