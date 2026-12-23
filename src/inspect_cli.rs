use std::io::{self, Read, Write};
use std::net::IpAddr;
use std::process::Stdio;
use std::sync::{Mutex, mpsc};

use clap::Args;
use dotm::config::{self, Workspace};
use dotm::target::inspect::{self, InspectMode, InspectRequest, InspectResponse};
use dotm::transport::ssh;

use crate::cli::HostSelectorArgs;

const MAX_RESPONSE_BYTES: usize = dotm::transport::MAX_CONTROL_FRAME_BYTES;
const MAX_DIAGNOSTIC_BYTES: usize = 16 * 1024;

#[derive(Args)]
pub(super) struct Options {
    #[command(flatten)]
    selector: HostSelectorArgs,
    /// 输出机器可读的 JSON
    #[arg(long)]
    pub json: bool,
}

impl Options {
    pub fn all(&self) -> bool {
        self.selector.all
    }

    pub fn remote(&self) -> bool {
        self.selector.all || !self.selector.hosts.is_empty()
    }

    pub fn targets(&self, workspace: Option<&Workspace>) -> Result<Vec<SshTarget>, config::Error> {
        if !self.remote() {
            return Ok(Vec::new());
        }
        let names = match workspace {
            Some(workspace) => self.selector.selected(&workspace.root)?,
            None if self.all() => return Err(config::Error::NoWorkspace),
            None => self.selector.explicit_hosts(),
        };
        for name in &names {
            if !ssh::valid_alias(name) {
                return Err(config::Error::Invalid(format!(
                    "{name:?} 不是有效的 OpenSSH 主机别名或 IP 地址"
                )));
            }
        }
        let addresses = match workspace {
            Some(workspace) => ssh::addresses(&workspace.root, &mut io::stderr().lock())?,
            None => Default::default(),
        };
        Ok(names
            .into_iter()
            .map(|name| SshTarget {
                address: addresses.get(&name).copied(),
                name,
            })
            .collect())
    }
}

pub(super) struct SshTarget {
    name: String,
    address: Option<IpAddr>,
}

pub(super) struct TargetResult {
    pub host: Option<String>,
    pub result: Result<InspectResponse, ProbeError>,
}

pub(super) struct ProbeError {
    pub code: u8,
    pub message: &'static str,
}

impl ProbeError {
    fn runtime(message: &'static str) -> Self {
        Self { code: 1, message }
    }
}

pub(super) fn inspect_targets(
    hosts: Vec<SshTarget>,
    jobs: usize,
    request: &InspectRequest,
) -> Vec<TargetResult> {
    if hosts.is_empty() {
        return vec![TargetResult {
            host: None,
            result: inspect::run_local(request).map_err(|error| {
                if error.kind() == io::ErrorKind::PermissionDenied {
                    ProbeError {
                        code: 3,
                        message: dotm::daemon::SOCKET_ACCESS_HINT,
                    }
                } else {
                    ProbeError::runtime("无法完成本机只读探测")
                }
            }),
        }];
    }
    let count = hosts.len();
    let queue = Mutex::new(hosts.into_iter().enumerate());
    let mut outcomes: Vec<_> = (0..count).map(|_| None).collect();
    std::thread::scope(|scope| {
        let (send, receive) = mpsc::channel();
        for _ in 0..jobs.min(count) {
            let send = send.clone();
            let queue = &queue;
            scope.spawn(move || {
                loop {
                    let next = queue.lock().expect("inspect queue").next();
                    let Some((index, host)) = next else { break };
                    let result = remote(&host, request);
                    if send
                        .send((
                            index,
                            TargetResult {
                                host: Some(host.name),
                                result,
                            },
                        ))
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
        drop(send);
        for (index, outcome) in receive {
            outcomes[index] = Some(outcome);
        }
    });
    outcomes
        .into_iter()
        .map(|outcome| outcome.expect("target result"))
        .collect()
}

fn remote(host: &SshTarget, request: &InspectRequest) -> Result<InspectResponse, ProbeError> {
    let mode = match request.mode {
        InspectMode::Status => "status",
        InspectMode::Doctor => "doctor",
    };
    let mut request_line =
        serde_json::to_vec(request).map_err(|_| ProbeError::runtime("无法编码只读探测请求"))?;
    request_line.push(b'\n');
    let mut child = ssh::inspect_command(&host.name, host.address)
        .and_then(|mut command| {
            command
                .args(["dotm", "__inspect", "--mode", mode])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
        })
        .map_err(|_| ProbeError::runtime("无法启动 OpenSSH 客户端"))?;
    let mut input = child.stdin.take().expect("piped stdin");
    let output = child.stdout.take().expect("piped stdout");
    let mut diagnostics = child.stderr.take().expect("piped stderr");
    let (status, output, diagnostic, sent) = std::thread::scope(|scope| {
        let sender = scope.spawn(move || input.write_all(&request_line));
        let diagnostic_reader = scope.spawn(move || -> io::Result<Vec<u8>> {
            let mut text = Vec::new();
            (&mut diagnostics)
                .take(MAX_DIAGNOSTIC_BYTES as u64)
                .read_to_end(&mut text)?;
            io::copy(&mut diagnostics, &mut io::sink())?;
            Ok(text)
        });
        let mut text = Vec::new();
        let read = output
            .take((MAX_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut text);
        if read.is_err() || text.len() > MAX_RESPONSE_BYTES {
            let _ = child.kill();
        }
        (
            child.wait(),
            read.map(|_| text),
            diagnostic_reader.join().expect("SSH diagnostic reader"),
            sender.join().expect("SSH request writer"),
        )
    });
    let status = status.map_err(|_| ProbeError::runtime("无法取得 SSH 探测退出状态"))?;
    let output = output.map_err(|_| ProbeError::runtime("无法读取 SSH 探测报告"))?;
    if output.len() > MAX_RESPONSE_BYTES {
        return Err(ProbeError::runtime("SSH 探测报告超过大小上限"));
    }
    if let Some(line) = output.strip_suffix(b"\n")
        && !line.contains(&b'\n')
        && let Ok(response) = serde_json::from_slice::<InspectResponse>(line)
        && response.mode() == request.mode
        && (0..=4).contains(&response.exit_code())
        && status.code() == Some(i32::from(response.wire_exit_code()))
    {
        sent.map_err(|_| ProbeError::runtime("无法发送 SSH 探测请求"))?;
        return Ok(response);
    }

    // Never print raw SSH stdout/stderr. Old targets include the command in
    // their rejection, while a missing executable normally exits 127.
    let diagnostic = String::from_utf8_lossy(diagnostic.as_deref().unwrap_or_default());
    if status.code() == Some(127)
        || diagnostic.contains("__inspect")
            && (diagnostic.contains("未知命令") || diagnostic.contains("unrecognized subcommand"))
    {
        Err(ProbeError::runtime(
            "SSH 目标缺少支持只读探测的 dotm，请安装或升级目标端 dotm",
        ))
    } else if status.code() == Some(255) {
        Err(ProbeError::runtime("SSH 连接或认证失败"))
    } else {
        Err(ProbeError::runtime("SSH 目标未返回有效的只读探测报告"))
    }
}

pub(super) fn config_exit_code(error: &config::Error) -> u8 {
    match error {
        config::Error::Io(error) if error.kind() == io::ErrorKind::PermissionDenied => 3,
        _ => error.exit_code(),
    }
}

pub(super) fn write_json(
    output: &mut impl Write,
    report: &impl serde::Serialize,
) -> io::Result<()> {
    serde_json::to_writer(&mut *output, report)?;
    writeln!(output)
}
