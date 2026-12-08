use std::collections::BTreeMap;
use std::io::{self, Write};
use std::net::IpAddr;
use std::path::Path;
use std::process::Command;

use crate::build;
use crate::config;

/// Resolve the workspace's optional SSH address table on the initiating machine.
pub fn addresses(
    workspace: &Path,
    stderr: &mut impl Write,
) -> Result<BTreeMap<String, IpAddr>, config::Error> {
    let path = workspace.join("hosts.rb");
    if !path.try_exists().map_err(config::Error::Io)? {
        return Ok(BTreeMap::new());
    }
    let output = build::ruby_command(workspace)
        .args(["-e", include_str!("hosts.rb")])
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
    if !valid_alias(alias) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid SSH alias {alias:?}"),
        ));
    }
    let mut ssh = Command::new("ssh");
    ssh.arg("-T");
    if let Some(ip) = address {
        // A fixed alias ControlPath can refer to a connection to the old address.
        ssh.args(["-o", &format!("HostName={ip}"), "-o", "ControlPath=none"]);
    }
    ssh.args(["--", alias]);
    Ok(ssh)
}

fn valid_alias(alias: &str) -> bool {
    alias.parse::<IpAddr>().is_ok()
        || (build::valid_host_name(alias)
            && !alias.starts_with('-')
            && alias
                .chars()
                .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.')))
}
