//! A bounded selector line precedes the existing verified bundle stream.
//! SSH receives a fixed command without user-controlled shell fragments.
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::process::Stdio;

use dotm::bundle::{self, EvaluatedBundle};
use dotm::state::StatePaths;
use dotm::sync::{Entry, Request};
use dotm::transport::{self, Frame, ssh};
use serde::{Deserialize, Serialize};

use super::Failure;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    bundle_sha256: String,
    entries: Vec<Entry>,
}

pub(super) fn local_host_via_daemon() -> Result<Option<String>, Failure> {
    let Some(client) = dotm::daemon::Client::connect()? else {
        return Ok(None);
    };
    let mut stdout = Vec::new();
    let code = client.proxy_stdio(
        dotm::daemon::Request::SyncRead { host_probe: true },
        io::empty(),
        &mut stdout,
        io::stderr().lock(),
    )?;
    if code != 0 {
        return Err(Failure(
            3,
            "cannot read the local host binding via dotm daemon".into(),
        ));
    }
    Ok(Some(
        serde_json::from_slice(&stdout).map_err(io::Error::other)?,
    ))
}

pub(crate) fn serve(host_probe: bool) -> io::Result<u8> {
    if !nix::unistd::geteuid().is_root()
        && let Some(client) = dotm::daemon::Client::connect()?
    {
        return client.proxy_stdio(
            dotm::daemon::Request::SyncRead { host_probe },
            io::stdin(),
            io::stdout().lock(),
            io::stderr().lock(),
        );
    }
    if host_probe {
        let machine = dotm::config::load_machine(Path::new(dotm::config::ConfigPaths::MACHINE))
            .map_err(io::Error::other)?;
        let host = dotm::config::effective_host(&machine, &StatePaths::default())
            .map_err(io::Error::other)?;
        serde_json::to_writer(io::stdout().lock(), &host.name)?;
        return Ok(0);
    }
    let mut input = io::stdin().lock();
    let mut line = Vec::new();
    (&mut input)
        .take(transport::MAX_CONTROL_FRAME_BYTES as u64)
        .read_until(b'\n', &mut line)?;
    if line.last() != Some(&b'\n') {
        return Err(io::Error::other("missing or oversized sync selector"));
    }
    let selector: Request = serde_json::from_slice(&line)?;
    let request = transport::receive(input, &[Frame::Standard]).map_err(io::Error::other)?;
    match dotm::target::sync::scan(&request.bundle, &StatePaths::default(), &selector) {
        Ok(entries) => {
            serde_json::to_writer(
                io::stdout().lock(),
                &Response {
                    bundle_sha256: request.sha256,
                    entries,
                },
            )?;
            Ok(0)
        }
        Err(error) => {
            let Failure(code, message) = error.into();
            crate::output::eprint_error(crate::output::Color::Auto, &message);
            Ok(code)
        }
    }
}

pub(super) fn read_remote(
    root: &Path,
    host: &str,
    request: &Request,
    package: &EvaluatedBundle,
) -> Result<Vec<Entry>, Failure> {
    let addresses = ssh::addresses(root, &mut io::stderr().lock())?;
    let mut child = ssh::command(host, addresses.get(host).copied())?
        .args(["/usr/bin/dotm", "__sync-read"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().expect("piped stdin");
    let output = child.stdout.take().expect("piped stdout");
    let digest = package.verified.sha256();
    let mut bytes = Vec::new();
    let (sent, received) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || -> io::Result<()> {
            serde_json::to_writer(&mut input, request)?;
            input.write_all(b"\n")?;
            transport::send(input, &package.bytes, digest)
        });
        let received = output
            .take(bundle::MAX_UNCOMPRESSED_BYTES + 1)
            .read_to_end(&mut bytes);
        (writer.join().expect("selector writer"), received)
    });
    let status = child.wait()?;
    received?;
    if !status.success() {
        return Err(Failure(
            match status.code() {
                Some(3) => 3,
                Some(4) => 4,
                _ => 1,
            },
            format!("目标端检查失败（{status}）"),
        ));
    }
    sent?;
    if bytes.len() as u64 > bundle::MAX_UNCOMPRESSED_BYTES {
        return Err(Failure(4, "目标端响应超出大小限制".into()));
    }
    let result: Response =
        serde_json::from_slice(&bytes).map_err(|_| Failure(4, "目标端检查响应无效".into()))?;
    if result.bundle_sha256 != digest {
        return Err(Failure(4, "目标端检查的配置包与当前请求不符".into()));
    }
    Ok(result.entries)
}

pub(super) fn try_read_via_daemon(
    request: &Request,
    package: &EvaluatedBundle,
) -> Result<Option<Vec<Entry>>, Failure> {
    let Some(client) = dotm::daemon::Client::connect()? else {
        return Ok(None);
    };
    let digest = package.verified.sha256();
    let mut stdin_bytes = Vec::new();
    serde_json::to_writer(&mut stdin_bytes, request).map_err(io::Error::other)?;
    stdin_bytes.push(b'\n');
    transport::send(&mut stdin_bytes, &package.bytes, digest)?;

    let mut bytes = Vec::new();
    let code = client.proxy_stdio(
        dotm::daemon::Request::SyncRead { host_probe: false },
        io::Cursor::new(stdin_bytes),
        &mut bytes,
        io::stderr().lock(),
    )?;
    if code != 0 {
        return Err(Failure(
            match code {
                3 => 3,
                4 => 4,
                _ => 1,
            },
            format!("目标端检查失败（退出码 {code}）"),
        ));
    }
    if bytes.len() as u64 > bundle::MAX_UNCOMPRESSED_BYTES {
        return Err(Failure(4, "目标端响应超出大小限制".into()));
    }
    let result: Response =
        serde_json::from_slice(&bytes).map_err(|_| Failure(4, "目标端检查响应无效".into()))?;
    if result.bundle_sha256 != digest {
        return Err(Failure(4, "目标端检查的配置包与当前请求不符".into()));
    }
    Ok(Some(result.entries))
}
