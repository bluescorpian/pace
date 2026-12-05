//! Where the tool keeps its state.

use std::path::PathBuf;

/// Environment variable that overrides the state directory.
pub const DIR_ENV: &str = "PACE_DIR";

/// The state directory: `PACE_DIR` when set, otherwise `pace` under the OS's
/// conventional place for persistent per-user state (`$XDG_STATE_HOME` or
/// `~/.local/state` on Linux, `~/Library/Application Support` on macOS,
/// `%LOCALAPPDATA%` on Windows).
pub fn state_dir() -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os(DIR_ENV).filter(|dir| !dir.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .map(|base| base.join("pace"))
        .ok_or_else(|| format!("cannot find a per-user state directory; set {DIR_ENV}"))
}
