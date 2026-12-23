use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

#[test]
fn target_rejects_incomplete_or_invalid_frames_before_reading_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let frame = |version, length, sha256: &str, payload: &str| {
        let header = json!({
            "frame_version": version,
            "expect_sha256": sha256,
            "bundle_size": length,
            "delete_decisions": [],
        });
        format!("{header}\n{payload}")
    };
    let long_frame = format!("{}{}", " ".repeat(4 * 1024 * 1024), frame(1, 0, digest, ""));
    let cases = [
        ("{".to_owned(), "control frame"),
        (frame(3, 3, digest, "abc"), "frame_version"),
        (frame(1, 4, digest, "abc"), "truncated"),
        (frame(1, 3, digest, "abx"), "SHA-256 mismatch"),
        (frame(1, 3, digest, "abcd"), "trailing"),
        (frame(2, 3, digest, "abx"), "SHA-256 mismatch"),
        (frame(4, 3, digest, "abx"), "SHA-256 mismatch"),
        (frame(4, 3, digest, "abcd"), "trailing"),
        (
            frame(1, 256 * 1024 * 1024 + 1, digest, ""),
            "bundle_size exceeds maximum allowed size",
        ),
        (long_frame, "control frame exceeds maximum size"),
    ];
    for (input, explanation) in cases {
        let mut child = Command::new(env!("CARGO_BIN_EXE_dotm"))
            .args(["__target", "--mode", "apply", "--json"])
            .current_dir(workspace.path())
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(4), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["command"], "apply");
        assert_eq!(report["hosts"], json!([]));
        let diagnostic = String::from_utf8(output.stderr).unwrap();
        assert!(diagnostic.contains(explanation), "{diagnostic}");
    }
}
