//! A stable lock inode serializes snapshots, appends, tail recovery and atomic replacements.
//! Unlike the process ownership marker, this lock also excludes handles in the same process.
use super::*;

pub(super) fn acquire(path: &Path) -> anyhow::Result<Option<File>> {
    if path.as_os_str().is_empty() {
        return Ok(None);
    }
    let file =
        private_file().read(true).write(true).create(true).truncate(false).open(path.with_extension("transaction"))?;
    file.lock()?;
    Ok(Some(file)) // closing the descriptor releases the OS lock, including after a crash
}
