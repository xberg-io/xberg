//! Whether the cache base accepts writes.

use std::io;
use std::path::Path;

use super::DoctorCheck;

pub(super) fn check(base: &Path, probe: &dyn Fn(&Path) -> io::Result<()>) -> Vec<DoctorCheck> {
    const NAME: &str = "cache.writable";
    vec![match probe(base) {
        Ok(()) => DoctorCheck::pass(NAME, format!("cache base {} is writable", base.display())),
        Err(error) if error.kind() == io::ErrorKind::Unsupported => {
            DoctorCheck::skip(NAME, "this platform has no writable filesystem to check")
        }
        Err(error) => DoctorCheck::fail(
            NAME,
            format!("cache base {} is not writable: {}", base.display(), error.kind()),
        ),
    }]
}

/// Create and remove a temporary file in `base`, or in its nearest existing ancestor when `base`
/// has not been created yet, so that no directory is left behind.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub(super) fn write_probe_file(base: &Path) -> io::Result<()> {
    // The last ancestor of a relative path is empty and stands for the current directory. ~keep
    let directory = base
        .ancestors()
        .map(|path| {
            if path.as_os_str().is_empty() {
                Path::new(".")
            } else {
                path
            }
        })
        .find(|path| path.exists())
        .unwrap_or(base);
    let nanos = std::time::SystemTime::UNIX_EPOCH
        .elapsed()
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    let path = directory.join(format!(".xberg-doctor-{}-{nanos}", std::process::id()));
    drop(std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?);
    std::fs::remove_file(path)
}

/// Reading the clock or the process id panics on this target, which has no filesystem either.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub(super) fn write_probe_file(_base: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::doctor::ProbeStatus;

    #[test]
    fn reports_pass_fail_and_skip_from_the_probe() {
        let base = Path::new("cache-base");
        let pass = check(base, &|_| Ok(()));
        assert_eq!(pass.len(), 1);
        assert_eq!(pass[0].name, "cache.writable");
        assert_eq!(pass[0].status, ProbeStatus::Pass);
        assert_eq!(pass[0].message, "cache base cache-base is writable");

        let fail = check(base, &|_| Err(io::ErrorKind::PermissionDenied.into()));
        assert_eq!(fail[0].status, ProbeStatus::Fail);
        assert_eq!(
            fail[0].message,
            "cache base cache-base is not writable: permission denied"
        );

        let skip = check(base, &|_| Err(io::ErrorKind::Unsupported.into()));
        assert_eq!(skip[0].status, ProbeStatus::Skip);
    }

    #[test]
    fn the_probe_leaves_nothing_behind() {
        let root = tempfile::tempdir().unwrap();
        write_probe_file(&root.path().join("absent").join("cache")).unwrap();
        write_probe_file(root.path()).unwrap();
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_relative_base_that_does_not_exist_yet_is_probed_in_the_current_directory() {
        let base = Path::new("xberg-doctor-absent-base").join("cache");
        write_probe_file(&base).unwrap();
        assert!(!Path::new("xberg-doctor-absent-base").exists());
    }
}
