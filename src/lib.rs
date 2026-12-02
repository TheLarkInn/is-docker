use std::fs;
use std::path::Path;
use std::sync::OnceLock;

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn has_docker_env_file_at(path: &Path) -> bool {
    fs::metadata(path).is_ok()
}

fn has_docker_in_cgroup_bytes(contents: &[u8]) -> bool {
    contains_bytes(contents, b"docker")
}

fn has_docker_in_cgroup_at(path: &Path) -> bool {
    match fs::read(path) {
        Ok(contents) => has_docker_in_cgroup_bytes(&contents),
        Err(_) => false,
    }
}

fn has_docker_mount_info_bytes(contents: &[u8]) -> bool {
    contents.split(|&b| b == b'\n').any(|line| {
        let mut fields = line
            .split(|&b| b.is_ascii_whitespace())
            .filter(|field| !field.is_empty());
        match (fields.nth(3), fields.next()) {
            (Some(root), Some(mount_point)) => {
                (contains_bytes(root, b"/docker/containers/")
                    || contains_bytes(root, b"/var-lib-docker/containers/"))
                    && !contains_bytes(mount_point, b"/docker/")
                    && !contains_bytes(mount_point, b"/var-lib-docker/")
            }
            _ => false,
        }
    })
}

fn has_docker_mount_info_at(path: &Path) -> bool {
    match fs::read(path) {
        Ok(contents) => has_docker_mount_info_bytes(&contents),
        Err(_) => false,
    }
}

fn is_docker_at(dockerenv: &Path, cgroup: &Path, mountinfo: &Path) -> bool {
    has_docker_env_file_at(dockerenv)
        || has_docker_in_cgroup_at(cgroup)
        || has_docker_mount_info_at(mountinfo)
}

pub fn is_docker() -> bool {
    static CACHED_RESULT: OnceLock<bool> = OnceLock::new();

    *CACHED_RESULT.get_or_init(|| {
        is_docker_at(
            Path::new("/.dockerenv"),
            Path::new("/proc/self/cgroup"),
            Path::new("/proc/self/mountinfo"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("is-docker-test-{}-{}", std::process::id(), id));
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn detects_docker_env_file() {
        let tmp = TempDir::new();
        let dockerenv = tmp.0.join(".dockerenv");
        fs::write(&dockerenv, b"").unwrap();
        assert!(is_docker_at(
            &dockerenv,
            &tmp.0.join("cgroup"),
            &tmp.0.join("mountinfo"),
        ));
    }

    #[test]
    fn detects_docker_in_cgroup() {
        let tmp = TempDir::new();
        let cgroup = tmp.0.join("cgroup");
        fs::write(&cgroup, b"1:name=systemd:/docker/8fa6c2872024\n0::/\n").unwrap();
        assert!(is_docker_at(
            &tmp.0.join("missing"),
            &cgroup,
            &tmp.0.join("mountinfo"),
        ));
    }

    #[test]
    fn detects_docker_via_mountinfo_on_cgroup_v2() {
        let tmp = TempDir::new();
        let cgroup = tmp.0.join("cgroup");
        let mountinfo = tmp.0.join("mountinfo");
        fs::write(&cgroup, b"0::/\n").unwrap();

        for sample in &[
            &b"1234 24 0:6 /docker/containers/abc123/hostname /etc/hostname rw,nosuid\n"[..],
            &b"680 655 254:1 /var/lib/docker/containers/7a0144/hosts /etc/hosts rw,relatime - ext4 /dev/vda1 rw\n"[..],
            &b"512 490 259:2 /home/u/.local/share/docker/containers/8fa6c2/resolv.conf /etc/resolv.conf rw,relatime\n"[..],
            &b"701 680 254:1 /var/snap/docker/common/var-lib-docker/containers/9bc123/hosts /etc/hosts rw\n"[..],
        ] {
            fs::write(&mountinfo, sample).unwrap();
            assert!(is_docker_at(&tmp.0.join("missing"), &cgroup, &mountinfo));
        }
    }

    #[test]
    fn ignores_host_mounts_and_non_docker_runtimes() {
        let host_mountinfo = b"\
642 29 0:115 / /var/lib/docker/containers/7a0144/mounts/shm rw,nosuid - tmpfs shm rw\n\
88 68 8:6 /var/lib/docker/containers/3597a1/hostname /var/lib/docker/overlay2/l1/merged/etc/hostname rw\n\
147 139 254:1 /docker/buildkit/executor/resolv.conf /etc/resolv.conf ro,relatime\n\
100 80 254:1 /containers/storage/overlay-containers/abc/userdata/hostname /etc/hostname rw\n";
        assert!(!has_docker_mount_info_bytes(host_mountinfo));

        let tmp = TempDir::new();
        assert!(!is_docker_at(
            &tmp.0.join("missing-env"),
            &tmp.0.join("missing-cgroup"),
            &tmp.0.join("missing-mountinfo"),
        ));
    }

    #[test]
    fn handles_non_utf8_bytes_in_proc_files() {
        let tmp = TempDir::new();
        let mountinfo = tmp.0.join("mountinfo");
        let mut raw = b"99 15 8:33 / /mnt/bad-\xff\xfe-utf8 rw - ext4 /dev/sdb1 rw\n".to_vec();
        raw.extend_from_slice(
            b"680 655 254:1 /var/lib/docker/containers/abc123/hosts /etc/hosts rw\n",
        );
        fs::write(&mountinfo, &raw).unwrap();
        assert!(is_docker_at(
            &tmp.0.join("missing-env"),
            &tmp.0.join("missing-cgroup"),
            &mountinfo,
        ));
    }

    #[test]
    fn cached_result_is_consistent() {
        assert_eq!(is_docker(), is_docker());
    }
}
