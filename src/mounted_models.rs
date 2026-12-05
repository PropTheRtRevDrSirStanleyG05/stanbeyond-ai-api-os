use crate::model_library::{
    self, ModelEntry, MountedModelDiscovery, MountedVolume, MOUNTED_MODEL_MAX_DEPTH,
    MOUNTED_MODEL_MAX_DIRECTORIES, MOUNTED_MODEL_MAX_ENTRIES, MOUNTED_MODEL_MAX_PATH_BYTES,
    MOUNTED_MODEL_MAX_RESULTS, MOUNTED_MODEL_MAX_VOLUMES,
};
use std::collections::HashSet;
use std::ffi::CString;
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

/// Find `.gguf` files below mounted block-device filesystems in the existing user-media roots.
/// The scan reads directory and file metadata only; it never opens model files or copies them.
pub fn discover_mounted_models() -> MountedModelDiscovery {
    let mount_contents = match fs::read_to_string("/proc/self/mounts") {
        Ok(contents) => contents,
        Err(_) => return MountedModelDiscovery::empty(false),
    };
    let volumes = model_library::parse_mounts(&mount_contents);
    let mount_points = model_library::parse_mount_points(&mount_contents);
    discover_volumes(volumes, &mount_points, true, &canonical_user_media_roots())
}

fn canonical_user_media_roots() -> Vec<PathBuf> {
    ["/media", "/mnt", "/run/media"]
        .iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .collect()
}

fn discover_volumes(
    mut volumes: Vec<MountedVolume>,
    mount_points: &[PathBuf],
    mount_table_available: bool,
    allowed_roots: &[PathBuf],
) -> MountedModelDiscovery {
    let mut result = MountedModelDiscovery::empty(mount_table_available);
    if !mount_table_available {
        return result;
    }

    volumes.sort_by(|left, right| left.mount_point.cmp(&right.mount_point));
    volumes.dedup_by(|left, right| left.mount_point == right.mount_point);
    if volumes.len() > MOUNTED_MODEL_MAX_VOLUMES {
        result.incomplete = true;
        volumes.truncate(MOUNTED_MODEL_MAX_VOLUMES);
    }

    for volume in volumes {
        if result.directories_scanned >= MOUNTED_MODEL_MAX_DIRECTORIES
            || result.entries_examined >= MOUNTED_MODEL_MAX_ENTRIES
            || result.models.len() >= MOUNTED_MODEL_MAX_RESULTS
        {
            result.incomplete = true;
            break;
        }
        let Some(root) = canonical_mount_root(&volume.mount_point, allowed_roots) else {
            result.scan_errors += 1;
            result.incomplete = true;
            continue;
        };
        let root_directory = match open_absolute_directory_no_symlinks(&root) {
            Ok(directory) => directory,
            Err(_) => {
                result.scan_errors += 1;
                result.incomplete = true;
                continue;
            }
        };
        let root_device = match directory_device(&root_directory) {
            Ok(device) => device,
            Err(_) => {
                result.scan_errors += 1;
                result.incomplete = true;
                continue;
            }
        };
        result.volumes_scanned += 1;
        let nested_mount_points = mount_points
            .iter()
            .filter(|mount_point| {
                *mount_point != &volume.mount_point && mount_point.starts_with(&volume.mount_point)
            })
            .cloned()
            .collect::<HashSet<_>>();
        scan_root(
            &root,
            &volume.mount_point,
            &nested_mount_points,
            &root_directory,
            root_device,
            volume.storage_tier,
            &mut result,
        );
    }

    result.models.sort_by(|left, right| {
        left.file_name
            .to_lowercase()
            .cmp(&right.file_name.to_lowercase())
            .then_with(|| left.path.cmp(&right.path))
    });
    result
}

fn canonical_mount_root(path: &Path, allowed_roots: &[PathBuf]) -> Option<PathBuf> {
    if !path.is_absolute()
        || !model_library::is_user_media_mount(path)
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return None;
    }
    let canonical = fs::canonicalize(path).ok()?;
    allowed_roots
        .iter()
        .any(|allowed_root| canonical.starts_with(allowed_root))
        .then_some(canonical)
}

fn open_directory_at(parent_fd: libc::c_int, name: &std::ffi::OsStr) -> io::Result<File> {
    let name = CString::new(name.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Invalid directory name."))?;
    // SAFETY: `name` is NUL-terminated and the descriptor is kept alive by its owning File.
    let descriptor = unsafe {
        libc::openat(
            parent_fd,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `openat` returned a new owned descriptor on success.
    Ok(unsafe { File::from_raw_fd(descriptor) })
}

/// Open every component from `/` with O_NOFOLLOW so a replaced path component cannot redirect
/// the scan through a symlink after the canonical mount path has been checked.
fn open_absolute_directory_no_symlinks(path: &Path) -> io::Result<File> {
    let root_name = CString::new("/").expect("root path has no NUL byte");
    // SAFETY: `root_name` is a valid NUL-terminated path string.
    let descriptor = unsafe {
        libc::open(
            root_name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `open` returned a new owned descriptor on success.
    let mut current = unsafe { File::from_raw_fd(descriptor) };
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name) => {
                current = open_directory_at(current.as_raw_fd(), name)?;
            }
            Component::ParentDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Mount path contains an unsupported component.",
                ));
            }
        }
    }
    Ok(current)
}

fn directory_device(directory: &File) -> io::Result<u64> {
    let mut status = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: `directory` is an open descriptor and `status` is writable storage.
    if unsafe { libc::fstat(directory.as_raw_fd(), status.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fstat` initialized status after returning success.
    let status = unsafe { status.assume_init() };
    if status.st_mode & libc::S_IFMT as libc::mode_t != libc::S_IFDIR as libc::mode_t {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Mounted root is not a directory.",
        ));
    }
    Ok(status.st_dev)
}

fn stat_entry_without_following_links(
    directory: &File,
    name: &std::ffi::OsStr,
) -> io::Result<libc::stat> {
    let name = CString::new(name.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Invalid entry name."))?;
    let mut status = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: `name` is NUL-terminated and `status` points to writable storage. The flag asks
    // the kernel to classify a symlink itself rather than its target.
    if unsafe {
        libc::fstatat(
            directory.as_raw_fd(),
            name.as_ptr(),
            status.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fstatat` initialized status after returning success.
    Ok(unsafe { status.assume_init() })
}

fn open_relative_directory(root: &File, relative: &Path, root_device: u64) -> io::Result<File> {
    let mut current = root.try_clone()?;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid relative directory path.",
            ));
        };
        current = open_directory_at(current.as_raw_fd(), name)?;
        if directory_device(&current)? != root_device {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "A nested mount boundary was reached.",
            ));
        }
    }
    Ok(current)
}

fn scan_root(
    root_path: &Path,
    mount_namespace_root: &Path,
    nested_mount_points: &HashSet<PathBuf>,
    root: &File,
    root_device: u64,
    storage_tier: model_library::StorageTier,
    result: &mut MountedModelDiscovery,
) {
    let mut pending = vec![(PathBuf::new(), 0_usize)];
    while let Some((relative, depth)) = pending.pop() {
        if result.directories_scanned >= MOUNTED_MODEL_MAX_DIRECTORIES {
            result.incomplete = true;
            break;
        }
        let directory = match open_relative_directory(root, &relative, root_device) {
            Ok(directory) => directory,
            Err(_) => {
                result.scan_errors += 1;
                result.incomplete = true;
                continue;
            }
        };
        result.directories_scanned += 1;
        let proc_fd_path = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
        let entries = match fs::read_dir(proc_fd_path) {
            Ok(entries) => entries,
            Err(_) => {
                result.scan_errors += 1;
                result.incomplete = true;
                continue;
            }
        };

        for entry in entries {
            if result.entries_examined >= MOUNTED_MODEL_MAX_ENTRIES {
                result.incomplete = true;
                return;
            }
            let name = match entry {
                Ok(entry) => entry.file_name(),
                Err(_) => {
                    result.entries_examined += 1;
                    result.scan_errors += 1;
                    result.incomplete = true;
                    continue;
                }
            };
            result.entries_examined += 1;
            let status = match stat_entry_without_following_links(&directory, &name) {
                Ok(status) => status,
                Err(_) => {
                    result.scan_errors += 1;
                    result.incomplete = true;
                    continue;
                }
            };
            let kind = status.st_mode & libc::S_IFMT as libc::mode_t;
            let entry_device = status.st_dev as u64;
            if kind == libc::S_IFDIR as libc::mode_t {
                let mount_namespace_path = mount_namespace_root.join(&relative).join(&name);
                if nested_mount_points.contains(&mount_namespace_path) {
                    result.incomplete = true;
                    continue;
                }
                if entry_device != root_device {
                    result.incomplete = true;
                    continue;
                }
                if depth >= MOUNTED_MODEL_MAX_DEPTH {
                    result.incomplete = true;
                    continue;
                }
                pending.push((relative.join(&name), depth + 1));
                continue;
            }
            if kind != libc::S_IFREG as libc::mode_t
                || entry_device != root_device
                || !is_gguf_name(&name)
            {
                continue;
            }

            let path = root_path.join(&relative).join(&name);
            if path.as_os_str().as_bytes().len() > MOUNTED_MODEL_MAX_PATH_BYTES {
                result.incomplete = true;
                continue;
            }
            if path.to_str().is_none() {
                result.incomplete = true;
                continue;
            }
            if result.models.len() >= MOUNTED_MODEL_MAX_RESULTS {
                result.incomplete = true;
                return;
            }
            result.models.push(ModelEntry {
                file_name: name.to_string_lossy().into_owned(),
                path,
                size_bytes: status.st_size.max(0) as u64,
                storage_tier,
            });
        }
    }
}

fn is_gguf_name(name: &std::ffi::OsStr) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|extension| extension.to_string_lossy().eq_ignore_ascii_case("gguf"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIRECTORY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let sequence = TEST_DIRECTORY_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "stanbeyond-mounted-discovery-test-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn scan_fixture_root(root_path: &Path) -> MountedModelDiscovery {
        scan_fixture_root_with_nested_mount_points(root_path, &[])
    }

    fn scan_fixture_root_with_nested_mount_points(
        root_path: &Path,
        nested_mount_points: &[PathBuf],
    ) -> MountedModelDiscovery {
        let root_path = fs::canonicalize(root_path).unwrap();
        let root = open_absolute_directory_no_symlinks(&root_path).unwrap();
        let device = directory_device(&root).unwrap();
        let mut result = MountedModelDiscovery::empty(true);
        result.volumes_scanned = 1;
        let nested_mount_points = nested_mount_points.iter().cloned().collect::<HashSet<_>>();
        scan_root(
            &root_path,
            &root_path,
            &nested_mount_points,
            &root,
            device,
            model_library::StorageTier::Unknown,
            &mut result,
        );
        result
            .models
            .sort_by(|left, right| left.path.cmp(&right.path));
        result
    }

    #[test]
    fn discovery_skips_nested_mountpoints_even_when_they_share_the_root_device() {
        let temporary = TestDirectory::new();
        let root = temporary.0.join("drive");
        let nested_mount = root.join("nested-mount");
        fs::create_dir_all(&nested_mount).unwrap();
        fs::write(nested_mount.join("hidden.gguf"), b"fixture").unwrap();

        let discovery = scan_fixture_root_with_nested_mount_points(&root, &[nested_mount]);
        assert!(discovery.models.is_empty());
        assert!(discovery.incomplete);
    }

    #[test]
    fn discovery_lists_regular_nested_ggufs_and_never_follows_symlinks() {
        let temporary = TestDirectory::new();
        let root = temporary.0.join("drive");
        let outside = temporary.0.join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::create_dir(root.join("models")).unwrap();
        fs::write(root.join("direct.gguf"), b"fixture").unwrap();
        fs::write(root.join("models/nested.gguf"), b"fixture").unwrap();
        fs::write(outside.join("secret.gguf"), b"outside").unwrap();
        symlink(&outside, root.join("linked-directory")).unwrap();
        symlink(outside.join("secret.gguf"), root.join("linked-file.gguf")).unwrap();
        fs::write(root.join("readme.txt"), b"ignore").unwrap();

        let discovery = scan_fixture_root(&root);
        let paths = discovery
            .models
            .iter()
            .map(|model| {
                model
                    .path
                    .strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();
        assert_eq!(paths, vec!["direct.gguf", "models/nested.gguf"]);
        assert!(discovery
            .models
            .iter()
            .all(|model| model.path.starts_with(&root)));
        assert!(discovery.models.iter().all(|model| model.size_bytes == 7));
        assert!(!discovery.incomplete);
    }

    #[test]
    fn discovery_reports_depth_and_result_caps_as_incomplete() {
        let temporary = TestDirectory::new();
        let root = temporary.0.join("drive");
        fs::create_dir(&root).unwrap();
        let mut deep = root.clone();
        for index in 0..=MOUNTED_MODEL_MAX_DEPTH {
            deep.push(format!("level-{index}"));
            fs::create_dir(&deep).unwrap();
        }
        fs::write(deep.join("too-deep.gguf"), b"fixture").unwrap();
        let depth_limited = scan_fixture_root(&root);
        assert!(depth_limited.incomplete);
        assert!(depth_limited.models.is_empty());

        let many = temporary.0.join("many");
        fs::create_dir(&many).unwrap();
        for index in 0..(MOUNTED_MODEL_MAX_RESULTS + 3) {
            fs::write(many.join(format!("model-{index:02}.gguf")), b"fixture").unwrap();
        }
        let result_limited = scan_fixture_root(&many);
        assert_eq!(result_limited.models.len(), MOUNTED_MODEL_MAX_RESULTS);
        assert!(result_limited.incomplete);
    }

    #[test]
    fn mounted_root_validation_rejects_parent_components_and_outside_roots() {
        let temporary = TestDirectory::new();
        let path = temporary.0.join("drive");
        fs::create_dir(&path).unwrap();
        let allowed = vec![temporary.0.clone()];
        assert_eq!(canonical_mount_root(&path, &allowed), None);
        assert_eq!(
            canonical_mount_root(Path::new("/media/../tmp"), &[PathBuf::from("/")]),
            None
        );
        assert!(canonical_mount_root(Path::new("/media/usb"), &[]).is_none());
    }
}
