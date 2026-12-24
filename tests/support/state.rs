use std::path::Path;

use dotm::state::StatePaths;

pub fn paths(root: &Path) -> StatePaths {
    StatePaths {
        database: root.join("state.db"),
        apply_lock: root.join("apply.lock"),
    }
}
