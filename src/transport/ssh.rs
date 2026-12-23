use std::collections::BTreeMap;
use std::io::{self, Write};
use std::net::IpAddr;
use std::path::Path;
use std::process::Command;

use crate::build;
use crate::config;
use crate::resources;

/// Resolve the workspace's optional SSH address table on the initiating machine.
pub fn addresses(
    workspace: &Path,
    stderr: &mut impl Write,
) -> Result<BTreeMap<String, IpAddr>, config::Error> {
    let path = workspace.join("hosts.rb");
    if !path.try_exists().map_err(config::Error::Io)? {
        return Ok(BTreeMap::new());
    }
    let code = resources::read_text("src/transport/hosts.rb").map_err(config::Error::Io)?;
    let output = build::ruby_command(workspace)
        .args(["-e", &code])
        .output()
        .map_err(config::Error::Io)?;
    stderr
        .write_all(&output.stderr)
        .map_err(config::Error::Io)?;
    if !output.status.success() {
        return Err(config::Error::Invalid(format!(
            "{}: SSH address evaluation failed ({})",
            path.display(),
            output.status
        )));
    }
    let entries: BTreeMap<String, Option<String>> = serde_json::from_slice(&output.stdout)
        .map_err(|error| config::Error::Invalid(format!("{}: {error}", path.display())))?;
    entries
        .into_iter()
        .filter_map(|(alias, ip)| ip.map(|ip| (alias, ip)))
        .map(|(alias, ip)| {
            let address = ip.parse().map_err(|_| {
                config::Error::Invalid(format!(
                    "{}: invalid IP address {ip:?} for host {alias:?}",
                    path.display()
                ))
            })?;
            Ok((alias, address))
        })
        .collect()
}

/// Start with an OpenSSH alias, optionally overriding just its network address.
/// Callers must supply a fixed remote command or quote each remote argument.
pub fn command(alias: &str, address: Option<IpAddr>) -> io::Result<Command> {
    command_with_prompts(alias, address, true, &[])
}

/// Start a worker that cannot prompt, including OpenSSH clients used by ProxyJump.
pub fn batch_command(alias: &str, address: Option<IpAddr>) -> io::Result<Command> {
    command_with_prompts(alias, address, false, &[])
}

/// Connect to a known host without changing host keys or opening local sockets.
pub fn inspect_command(alias: &str, address: Option<IpAddr>) -> io::Result<Command> {
    command_with_prompts(
        alias,
        address,
        false,
        &[
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "UpdateHostKeys=no",
            "-o",
            "ControlPath=none",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "PermitLocalCommand=no",
        ],
    )
}

pub fn may_prompt() -> bool {
    let askpass = std::env::var("SSH_ASKPASS_REQUIRE").unwrap_or_default();
    std::fs::File::open("/dev/tty").is_ok()
        || askpass.eq_ignore_ascii_case("force")
        || (!askpass.eq_ignore_ascii_case("never")
            && ["DISPLAY", "WAYLAND_DISPLAY"]
                .iter()
                .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty())))
}

fn command_with_prompts(
    alias: &str,
    address: Option<IpAddr>,
    prompts: bool,
    options: &[&str],
) -> io::Result<Command> {
    if !valid_alias(alias) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid SSH alias {alias:?}"),
        ));
    }
    let mut ssh = Command::new("ssh");
    ssh.arg("-T").args(options);
    if !prompts {
        // OpenSSH does not forward BatchMode to the client it starts for ProxyJump.
        // Force a failed askpass there too, keeping the user's terminal untouched.
        ssh.args(["-o", "BatchMode=yes"])
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env("SSH_ASKPASS", "");
    }
    if let Some(ip) = address {
        // A fixed alias ControlPath can refer to a connection to the old address.
        ssh.args(["-o", &format!("HostName={ip}"), "-o", "ControlPath=none"]);
    }
    ssh.args(["--", alias]);
    Ok(ssh)
}

/// Check whether a logical host name is accepted by the SSH transport.
pub fn valid_alias(alias: &str) -> bool {
    alias.parse::<IpAddr>().is_ok()
        || (build::valid_host_name(alias)
            && !alias.starts_with('-')
            && alias
                .chars()
                .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.')))
}
