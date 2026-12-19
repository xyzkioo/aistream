use std::path::{Path, PathBuf};

use tracing::warn;

/// Resolve the default data directory (for `captures/` and `certs/`).
/// Anchored to the executable directory so invoking `aistream` from any workspace works seamlessly.
/// During `cargo run` (`<repo>/target/{debug,release}/aistream`), falls back to `<repo>`.
pub fn default_data_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let is_cargo_target = dir
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n == "debug" || n == "release")
                .unwrap_or(false)
                && dir
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .map(|n| n == "target")
                    .unwrap_or(false);

            if is_cargo_target {
                if let Some(repo_root) = dir.parent().and_then(|p| p.parent()) {
                    if repo_root.join("Cargo.toml").is_file() {
                        return repo_root.to_path_buf();
                    }
                }
            }
            return dir.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Convert a path to an absolute string without Windows `\\?\` extended-length prefix.
pub fn clean_abs_path(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{stripped}");
        }
        if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            return stripped.to_owned();
        }
    }
    raw.into_owned()
}

/// Native in-process cross-platform clipboard write (< 1ms, no PowerShell subprocess).
pub fn copy_to_clipboard(text: &str) -> bool {
    match arboard::Clipboard::new().and_then(|mut cb| cb.set_text(text.to_owned())) {
        Ok(()) => true,
        Err(err) => {
            warn!(error = %err, "写入系统剪贴板失败");
            false
        }
    }
}

/// Open a local file/folder or URL with the OS default handler.
pub fn open_target(target: &str) -> bool {
    match open::that(target) {
        Ok(()) => true,
        Err(err) => {
            warn!(target = %target, error = %err, "调用系统打开路径/链接失败");
            false
        }
    }
}
