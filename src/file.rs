//! Files that have to survive a loss of power.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// Returns once the file or directory is on the disk and survives a loss of
/// power.
pub(crate) fn flush(file: &File) -> io::Result<()> {
    file.sync_all()
}

/// Replaces a file as a whole, for this process's user alone. When it returns,
/// the new one survives a loss of power.
///
/// # Errors
///
/// The file is then the old one or the new one.
pub(crate) fn replace(
    file: &Path,
    bytes: &[u8],
    flush: fn(&File) -> io::Result<()>,
) -> io::Result<()> {
    let mut name = file.file_name().unwrap_or_default().to_owned();
    name.push(".new");
    let new = file.with_file_name(name);
    let mut out = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&new)?;
    out.write_all(bytes)?;
    out.write_all(b"\n")?;
    flush(&out)?;
    fs::rename(&new, file)?;
    // The rename itself reaches the disk with the directory.
    flush(&File::open(file.parent().unwrap_or(Path::new("/")))?)
}
