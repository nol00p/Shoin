use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

/// A concurrent fork can inherit a writable descriptor until exec, making
/// Linux reject the script with ETXTBSY. Only cp opens the executable for
/// writing, and we wait for it to exit before returning.
pub(crate) fn write_executable(path: impl AsRef<Path>, contents: &str) {
    let path = path.as_ref();
    let mut source = path.as_os_str().to_owned();
    source.push(".source");
    fs::write(&source, contents).unwrap();
    let status = Command::new("/bin/cp").arg(&source).arg(path).status().unwrap();
    assert!(status.success(), "copying fixture to {} failed: {status}", path.display());
    fs::remove_file(source).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}
