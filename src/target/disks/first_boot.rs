use std::io;

use nix::unistd::geteuid;

use crate::state::{ApplyStore, StatePaths};

use super::apply_pending_disk_directories;

pub fn run() -> io::Result<u8> {
    if !geteuid().is_root() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "初始化延迟分区目录需要 root 权限",
        ));
    }
    let paths = StatePaths::default();
    let lock = paths.lock_apply()?;
    let Some(host) = paths.read_apply_binding(&lock).map_err(io::Error::other)? else {
        return Ok(0);
    };
    let mut store = ApplyStore::open(&paths, &lock).map_err(io::Error::other)?;
    let tasks = store
        .pending_disk_directory_tasks(&host)
        .map_err(io::Error::other)?;
    let mut failed = false;
    for task in tasks {
        let error = apply_pending_disk_directories(&host, std::slice::from_ref(&task))
            .err()
            .map(|error| format!("{}: {error}", task.mountpoint));
        if let Some(error) = &error {
            eprintln!("{error}");
            failed = true;
        }
        store
            .finish_disk_directory_task(&task.mountpoint, error.as_deref())
            .map_err(io::Error::other)?;
    }
    Ok(u8::from(failed))
}
