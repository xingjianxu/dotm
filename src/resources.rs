use std::fs;
use std::io;
use std::path::{Component, Path};

/// Root of the resource tree installed by the package or used by a Cargo build.
pub fn root() -> &'static Path {
    Path::new(option_env!("DOTM_RESOURCE_ROOT").unwrap_or(env!("CARGO_MANIFEST_DIR")))
}

/// Read a packaged resource by its repository-relative path.
pub fn read(path: &str) -> io::Result<Vec<u8>> {
    let relative = Path::new(path);
    if path.is_empty()
        || !relative
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid dotm resource path {path:?}"),
        ));
    }
    let path = root().join(relative);
    fs::read(&path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot read dotm resource {}: {error}", path.display()),
        )
    })
}

pub fn read_text(path: &str) -> io::Result<String> {
    String::from_utf8(read(path)?).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "cannot read dotm resource {} as UTF-8: {error}",
                root().join(path).display()
            ),
        )
    })
}
