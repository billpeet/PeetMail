//! The copy of `peetmail-cli` that PeetMail puts where agents find it (src-tauri/src/agent/program.rs).
//! What the app and the uninstaller both have to know of it.

use std::io;
use std::path::{Path, PathBuf};

/// The folder beside PeetMail it's in on Windows. Not `bin`: PeetMail can be in a folder that has one.
pub const FOLDER: &str = "peetmail-cli";
pub const NAME: &str = if cfg!(windows) { "peetmail-cli.exe" } else { "peetmail-cli" };
/// What's only there while the copy is being replaced: this, something random, and `.new` or `.old`.
const HALFWAY: &str = ".peetmail-cli-";

/// The name for one of those.
pub fn halfway(folder: &Path, random: u64, end: &str) -> PathBuf {
    folder.join(format!("{HALFWAY}{random:016x}.{end}"))
}

/// Removes what an interrupted change left, and what was still running the last time.
pub fn tidy(folder: &Path) {
    for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = file.file_name();
        let is_ours = name.to_str().and_then(|n| n.strip_prefix(HALFWAY)?.split_once('.')).is_some_and(|(random, end)| {
            random.len() == 16 && random.bytes().all(|b| b.is_ascii_hexdigit()) && (end == "new" || end == "old")
        });
        if is_ours {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

/// PeetMail is being uninstalled: takes away the copy of `program` in the folder, and then the
/// folder if nothing else is in it. A file that isn't the same program is somebody's.
pub fn uninstall(program: &Path, folder: &Path) -> io::Result<()> {
    tidy(folder);
    let copy = folder.join(NAME);
    if std::fs::symlink_metadata(&copy).is_ok_and(|m| m.is_file()) && std::fs::read(&copy)? == std::fs::read(program)? {
        std::fs::remove_file(&copy)?;
    }
    let _ = std::fs::remove_dir(folder);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uninstalling_takes_only_what_peetmail_put_there() {
        let dir = std::env::temp_dir().join(format!("peetmail-uninstall-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (program, folder) = (dir.join("program"), dir.join(FOLDER));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&program, "ours").unwrap();
        std::fs::write(folder.join(NAME), "ours").unwrap();
        std::fs::write(halfway(&folder, 7, "old"), "older").unwrap();
        uninstall(&program, &folder).unwrap();
        assert!(!folder.exists());
        // Nothing there, nothing to do.
        uninstall(&program, &folder).unwrap();

        std::fs::create_dir_all(&folder).unwrap();
        let theirs = [NAME, ".peetmail-cli-notes.old", "notes.txt"];
        theirs.iter().for_each(|name| std::fs::write(folder.join(name), "theirs").unwrap());
        uninstall(&program, &folder).unwrap();
        assert!(theirs.iter().all(|name| std::fs::read_to_string(folder.join(name)).unwrap() == "theirs"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
