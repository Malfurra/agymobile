use crate::config::{unix_now_secs, write_file_atomic, EngineConfig};
use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
};
use tokio::{
    process::Command,
    sync::{watch, Mutex, RwLock},
};
use tracing::{info, warn};

const UBUNTU_READY_STAMP: &str = ".ubuntu-ready";
const UBUNTU_DISTRO_LABEL: &str = "Ubuntu 24.04 LTS (Noble Numbat)";

#[derive(Debug, Clone, Serialize)]
pub struct UbuntuStatus {
    pub state: String,
    pub ready: bool,
    pub proot_available: bool,
    pub tarball_present: bool,
    pub distro: String,
    pub rootfs_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_release: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

struct UbuntuInner {
    state: String,
    message: String,
    error: Option<String>,
}

pub struct UbuntuManager {
    config: Arc<EngineConfig>,
    inner: RwLock<UbuntuInner>,
    extract_lock: Mutex<()>,
}

impl UbuntuManager {
    pub fn new(config: Arc<EngineConfig>) -> Self {
        let ready = is_rootfs_ready(&config.ubuntu_rootfs_dir);
        let tarball = config.ubuntu_tarball_candidate().is_some();
        let proot_ok = config.proot_binary().is_some();

        let (state, message) = if ready && proot_ok {
            ("ready".to_string(), format!("{UBUNTU_DISTRO_LABEL} ready"))
        } else if tarball && proot_ok {
            (
                "pending".to_string(),
                "Ubuntu 24.04 rootfs staged — ready to extract".to_string(),
            )
        } else if !proot_ok {
            (
                "unavailable".to_string(),
                "PRoot binary not bundled on this host; using native Bash".to_string(),
            )
        } else {
            (
                "missing".to_string(),
                "Waiting for Ubuntu 24.04 LTS rootfs asset…".to_string(),
            )
        };

        Self {
            config,
            inner: RwLock::new(UbuntuInner {
                state,
                message,
                error: None,
            }),
            extract_lock: Mutex::new(()),
        }
    }

    pub async fn status(&self) -> UbuntuStatus {
        let ready = is_rootfs_ready(&self.config.ubuntu_rootfs_dir);
        let proot_ok = self.config.proot_binary().is_some();
        let tarball = self.config.ubuntu_tarball_candidate().is_some();
        let os_release = read_os_pretty_name(&self.config.ubuntu_rootfs_dir);

        let guard = self.inner.read().await;
        let state = if ready && proot_ok {
            "ready".to_string()
        } else {
            guard.state.clone()
        };
        let message = if ready && proot_ok {
            os_release
                .clone()
                .unwrap_or_else(|| format!("{UBUNTU_DISTRO_LABEL} ready"))
        } else {
            guard.message.clone()
        };

        UbuntuStatus {
            state,
            ready: ready && proot_ok,
            proot_available: proot_ok,
            tarball_present: tarball,
            distro: UBUNTU_DISTRO_LABEL.to_string(),
            rootfs_dir: self.config.ubuntu_rootfs_dir.to_string_lossy().into_owned(),
            os_release,
            message,
            error: guard.error.clone(),
        }
    }

    /// Background watcher that waits briefly for Android's `StorageHelper` to finish
    /// copying `ubuntu-24.04-rootfs.tar.gz` into `$PREFIX/tmp/` and extracts it silently
    /// so Terminal launches directly into Ubuntu 24.04 LTS with zero user setup.
    pub fn spawn_auto_bootstrap(self: &Arc<Self>, mut shutdown: watch::Receiver<bool>) {
        #[cfg(not(test))]
        {
            if self.config.proot_binary().is_none() {
                return;
            }
            let mgr = Arc::clone(self);
            tokio::spawn(async move {
                if is_rootfs_ready(&mgr.config.ubuntu_rootfs_dir) {
                    let _ = configure_ubuntu_rootfs(&mgr.config);
                    return;
                }
                for _ in 0..90 {
                    if *shutdown.borrow() {
                        return;
                    }
                    if mgr.config.ubuntu_tarball_candidate().is_some() {
                        if let Err(err) = mgr.ensure_extracted().await {
                            warn!("Background Ubuntu 24.04 extraction failed: {err}");
                        }
                        return;
                    }
                    tokio::select! {
                        _ = shutdown.changed() => return,
                        _ = tokio::time::sleep(std::time::Duration::from_millis(500)) => {}
                    }
                }
            });
        }
        #[cfg(test)]
        let _ = &mut shutdown;
    }

    pub async fn ensure_extracted(&self) -> Result<UbuntuStatus> {
        let _guard = self.extract_lock.lock().await;

        if is_rootfs_ready(&self.config.ubuntu_rootfs_dir) {
            configure_ubuntu_rootfs(&self.config)?;
            {
                let mut inner = self.inner.write().await;
                inner.state = "ready".to_string();
                inner.message = format!("{UBUNTU_DISTRO_LABEL} ready");
                inner.error = None;
            }
            return Ok(self.status().await);
        }

        if self.config.proot_binary().is_none() {
            return Err(anyhow!("PRoot binary (libproot.so) is not available"));
        }

        let Some(tarball_path) = self.config.ubuntu_tarball_candidate() else {
            return Err(anyhow!(
                "Ubuntu 24.04 rootfs archive is still staging at {}",
                self.config.ubuntu_tarball_path.display()
            ));
        };

        {
            let mut inner = self.inner.write().await;
            inner.state = "extracting".to_string();
            inner.message = "Unpacking Ubuntu 24.04 LTS (Noble Numbat) rootfs…".to_string();
            inner.error = None;
        }

        let res = extract_rootfs_archive(&self.config, &tarball_path).await;
        match res {
            Ok(()) => {
                configure_ubuntu_rootfs(&self.config)?;
                let stamp = self.config.ubuntu_rootfs_dir.join(UBUNTU_READY_STAMP);
                write_file_atomic(
                    &stamp,
                    format!("ubuntu-24.04-ready:{}\n", unix_now_secs()).as_bytes(),
                    0o644,
                )?;
                let _ = fs::remove_file(&tarball_path);
                {
                    let mut inner = self.inner.write().await;
                    inner.state = "ready".to_string();
                    inner.message = format!("{UBUNTU_DISTRO_LABEL} ready");
                    inner.error = None;
                }
                info!(
                    rootfs = %self.config.ubuntu_rootfs_dir.display(),
                    "Ubuntu 24.04 LTS rootfs extracted and configured"
                );
                Ok(self.status().await)
            }
            Err(err) => {
                let msg = err.to_string();
                {
                    let mut inner = self.inner.write().await;
                    inner.state = "error".to_string();
                    inner.message = "Failed to unpack Ubuntu 24.04 rootfs".to_string();
                    inner.error = Some(msg.clone());
                }
                Err(err)
            }
        }
    }
}

pub fn is_rootfs_ready(rootfs_dir: &Path) -> bool {
    rootfs_dir.join(UBUNTU_READY_STAMP).is_file()
        && (rootfs_dir.join("usr/bin/bash").is_file() || rootfs_dir.join("bin/bash").exists())
}

pub fn read_os_pretty_name(rootfs_dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(rootfs_dir.join("etc/os-release")).ok()?;
    for line in raw.lines() {
        if let Some(val) = line.strip_prefix("PRETTY_NAME=") {
            let trimmed = val.trim().trim_matches('"').trim_matches('\'').trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

async fn extract_rootfs_archive(config: &EngineConfig, tarball: &Path) -> Result<()> {
    let rootfs = &config.ubuntu_rootfs_dir;
    if rootfs.exists() {
        let _ = fs::remove_dir_all(rootfs);
    }
    fs::create_dir_all(rootfs)
        .with_context(|| format!("Failed to create Ubuntu rootfs dir {}", rootfs.display()))?;

    let tar_bin = config
        .tar_binary()
        .or_else(|| which_system_binary("tar"))
        .ok_or_else(|| anyhow!("No tar binary found to unpack Ubuntu 24.04 rootfs"))?;
    let gzip_bin = config.gzip_binary();
    let xz_bin = config.xz_binary();

    // Prefer extracting through `proot --link2symlink` so hardlinks inside Ubuntu 24.04's
    // base rootfs transparently convert to symlinks on restricted Android filesystems.
    if let Some(proot_bin) = config.proot_binary() {
        let mut cmd = Command::new(&proot_bin);
        apply_proot_host_env(&mut cmd, config);
        cmd.arg("--link2symlink").arg(&tar_bin);
        append_tar_extract_args(&mut cmd, xz_bin.as_deref(), gzip_bin.as_deref(), tarball, rootfs);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Ok(out) = cmd.output().await {
            if out.status.success()
                && (rootfs.join("usr/bin/bash").is_file() || rootfs.join("bin/bash").exists())
            {
                return Ok(());
            }
            let err_s = String::from_utf8_lossy(&out.stderr);
            warn!("proot-assisted tar extraction returned non-zero ({}), falling back to direct tar", err_s.trim());
        }
    }

    let mut cmd = Command::new(&tar_bin);
    apply_host_tool_env(&mut cmd, config);
    append_tar_extract_args(&mut cmd, xz_bin.as_deref(), gzip_bin.as_deref(), tarball, rootfs);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = cmd
        .output()
        .await
        .with_context(|| format!("Failed to invoke tar at {}", tar_bin.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !(rootfs.join("usr/bin/bash").is_file() || rootfs.join("bin/bash").exists()) {
            return Err(anyhow!(
                "Ubuntu 24.04 tar extraction failed (exit {:?}): {}",
                output.status.code(),
                stderr.trim()
            ));
        }
        warn!(
            "tar completed with non-fatal warnings while unpacking Ubuntu 24.04: {}",
            stderr.trim()
        );
    }

    if !(rootfs.join("usr/bin/bash").is_file() || rootfs.join("bin/bash").exists()) {
        return Err(anyhow!(
            "Ubuntu 24.04 rootfs extraction completed without /usr/bin/bash"
        ));
    }
    Ok(())
}

fn append_tar_extract_args(
    cmd: &mut Command,
    xz_bin: Option<&Path>,
    gzip_bin: Option<&Path>,
    tarball: &Path,
    rootfs: &Path,
) {
    cmd.arg("--no-same-owner")
        .arg("--delay-directory-restore")
        .arg("--exclude=dev/*")
        .arg("--exclude=./dev/*");
    let is_xz = tarball
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("xz"));
    if is_xz {
        if let Some(xz) = xz_bin {
            cmd.arg(format!("--use-compress-program={}", xz.display()));
        } else {
            cmd.arg("-J");
        }
    } else if let Some(gz) = gzip_bin {
        cmd.arg(format!("--use-compress-program={}", gz.display()));
    } else {
        cmd.arg("-z");
    }
    cmd.arg("-xf").arg(tarball).arg("-C").arg(rootfs);
}

fn apply_host_tool_env(cmd: &mut Command, config: &EngineConfig) {
    cmd.env("PATH", config.composed_path());
    cmd.env("TMPDIR", &config.tmp_dir);
    cmd.env("LD_LIBRARY_PATH", &config.native_lib_dir);
    cmd.env_remove("LD_PRELOAD");
}

fn apply_proot_host_env(cmd: &mut Command, config: &EngineConfig) {
    apply_host_tool_env(cmd, config);
    cmd.env("PROOT_TMP_DIR", &config.tmp_dir);
    cmd.env("PROOT_NO_SECCOMP", "1");
    if let Some(loader) = config.proot_loader_binary() {
        cmd.env("PROOT_LOADER", loader);
    }
}

fn which_system_binary(name: &str) -> Option<PathBuf> {
    for dir in ["/usr/bin", "/bin", "/system/bin"] {
        let cand = PathBuf::from(dir).join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Applies Termux `proot-distro` standard Android compatibility patches to an extracted
/// Ubuntu 24.04 LTS rootfs so `apt`, `dpkg`, DNS resolution, `/proc` utilities (`ps`,
/// `top`, `htop`, `free`, `nproc`), and interactive bash work cleanly without root.
pub fn configure_ubuntu_rootfs(config: &EngineConfig) -> Result<()> {
    let rootfs = &config.ubuntu_rootfs_dir;
    let proc_dir = &config.ubuntu_proc_dir;
    let shm_dir = config.tmp_dir.join("shm");

    for dir in [
        proc_dir.clone(),
        shm_dir,
        rootfs.join("etc"),
        rootfs.join("etc/apt/apt.conf.d"),
        rootfs.join("etc/profile.d"),
        rootfs.join("etc/ssl/certs"),
        rootfs.join("usr/sbin"),
        rootfs.join("usr/local/bin"),
        rootfs.join("root"),
        rootfs.join("root/workspace"),
        rootfs.join("tmp"),
        rootfs.join("var/tmp"),
        rootfs.join("var/cache/apt/archives/partial"),
        rootfs.join("var/lib/apt/lists/partial"),
        rootfs.join("opt/singularity/bin"),
        rootfs.join("sdcard"),
    ] {
        fs::create_dir_all(&dir)?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for tmp_like in [rootfs.join("tmp"), rootfs.join("var/tmp")] {
            let _ = fs::set_permissions(&tmp_like, fs::Permissions::from_mode(0o1777));
        }
    }

    // Seed CA certificates bundle from Singularity assets so HTTPS works inside Ubuntu
    // immediately even before running `sudo apt install ca-certificates`.
    let guest_ca = rootfs.join("etc/ssl/certs/ca-certificates.crt");
    let host_ca = config.agy_runtime_dir.join("certs/ca-certificates.crt");
    if !guest_ca.is_file() && host_ca.is_file() {
        let _ = fs::copy(&host_ca, &guest_ca);
    }

    // 1. DNS + loopback hosts (Android does not ship /etc/resolv.conf).
    let resolv_path = rootfs.join("etc/resolv.conf");
    if resolv_path.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
        let _ = fs::remove_file(&resolv_path);
    }
    write_file_atomic(
        &resolv_path,
        b"nameserver 8.8.8.8\nnameserver 1.1.1.1\nnameserver 9.9.9.9\n",
        0o644,
    )?;

    let hosts_path = rootfs.join("etc/hosts");
    if !hosts_path.is_file() {
        write_file_atomic(
            &hosts_path,
            b"127.0.0.1 localhost ubuntu\n::1 localhost ip6-localhost ip6-loopback\n",
            0o644,
        )?;
    }

    // 2. APT / dpkg proot-safe config (disable unprivileged `_apt` sandbox + fsync slowdown).
    write_file_atomic(
        &rootfs.join("etc/apt/apt.conf.d/99singularity-proot"),
        concat!(
            "APT::Sandbox::User \"root\";\n",
            "DPkg::Options { \"--force-unsafe-io\"; };\n",
            "Acquire::Retries \"3\";\n",
            "Acquire::http::Timeout \"25\";\n",
            "Acquire::https::Timeout \"25\";\n",
            "Acquire::Check-Valid-Until \"false\";\n"
        )
        .as_bytes(),
        0o644,
    )?;

    // 2b. Seed Android process GIDs into /etc/group so login shells, `groups`, `id`, and
    // `sudo` never print "groups: cannot find name for group ID 3003 / 9997 / ...".
    seed_android_groups_into_etc_group(rootfs)?;

    // 2c. PRoot-safe `sudo` shim in `/usr/local/bin/sudo` (takes priority over `/usr/bin/sudo`
    // which otherwise fails under non-root Android PRoot due to `nosuid` mount flags).
    write_file_atomic(
        &rootfs.join("usr/local/bin/sudo"),
        concat!(
            "#!/bin/bash\n",
            "while [ $# -gt 0 ]; do\n",
            "  case \"$1\" in\n",
            "    -i|-s)\n",
            "      shift\n",
            "      if [ $# -eq 0 ]; then exec /bin/bash --login; fi\n",
            "      ;;\n",
            "    -u|-g|-C|-p|-t|-r|-h)\n",
            "      shift 2 2>/dev/null || shift\n",
            "      ;;\n",
            "    -E|-H|-S|-n|-k|-K|-A|-b|-P|-v|-l)\n",
            "      shift\n",
            "      ;;\n",
            "    --)\n",
            "      shift; break\n",
            "      ;;\n",
            "    -*)\n",
            "      shift\n",
            "      ;;\n",
            "    *)\n",
            "      break\n",
            "      ;;\n",
            "  esac\n",
            "done\n",
            "if [ $# -eq 0 ]; then\n",
            "  exec /bin/bash --login\n",
            "fi\n",
            "if [ \"$1\" = \"su\" ]; then\n",
            "  shift\n",
            "  while [ $# -gt 0 ]; do\n",
            "    case \"$1\" in\n",
            "      -|-l|--login|root) shift ;;\n",
            "      -c)\n",
            "        shift\n",
            "        exec /bin/bash -lc \"${1:-}\"\n",
            "        ;;\n",
            "      *) break ;;\n",
            "    esac\n",
            "  done\n",
            "  exec /bin/bash --login\n",
            "fi\n",
            "exec \"$@\"\n"
        )
        .as_bytes(),
        0o755,
    )?;

    // 3. Prevent dpkg postinst scripts from attempting to start systemd services.
    write_file_atomic(
        &rootfs.join("usr/sbin/policy-rc.d"),
        b"#!/bin/sh\nexit 101\n",
        0o755,
    )?;

    // 4. Synthetic Android-readable /proc files for ps, top, htop, free, nproc, uptime.
    write_file_atomic(
        &proc_dir.join("stat"),
        concat!(
            "cpu  10500 0 8200 420000 120 0 60 0 0 0\n",
            "cpu0 2625 0 2050 105000 30 0 15 0 0 0\n",
            "cpu1 2625 0 2050 105000 30 0 15 0 0 0\n",
            "cpu2 2625 0 2050 105000 30 0 15 0 0 0\n",
            "cpu3 2625 0 2050 105000 30 0 15 0 0 0\n",
            "intr 0\n",
            "ctxt 128400\n",
            "btime 1700000000\n",
            "processes 1024\n",
            "procs_running 1\n",
            "procs_blocked 0\n"
        )
        .as_bytes(),
        0o644,
    )?;
    write_file_atomic(&proc_dir.join("loadavg"), b"0.12 0.08 0.05 1/128 1\n", 0o644)?;
    write_file_atomic(&proc_dir.join("uptime"), b"3600.00 14400.00\n", 0o644)?;
    write_file_atomic(
        &proc_dir.join("version"),
        b"Linux version 6.6.0-singularity (Ubuntu 24.04 LTS PRoot) #1 SMP PREEMPT\n",
        0o644,
    )?;
    write_file_atomic(
        &proc_dir.join("vmstat"),
        concat!(
            "nr_free_pages 262144\n",
            "nr_active_anon 65536\n",
            "nr_inactive_anon 32768\n",
            "nr_active_file 65536\n",
            "nr_inactive_file 65536\n",
            "pgpgin 1024\n",
            "pgpgout 512\n",
            "pswpin 0\n",
            "pswpout 0\n",
            "pgfault 4096\n"
        )
        .as_bytes(),
        0o644,
    )?;

    // 5. One-command Ubuntu developer toolchain installer.
    write_file_atomic(
        &rootfs.join("usr/local/bin/ubuntu-devtools"),
        concat!(
            "#!/bin/bash\n",
            "set -e\n",
            "echo -e '\\033[1;36m[*] Updating Ubuntu 24.04 LTS (Noble Numbat) package lists...\\033[0m'\n",
            "apt-get update\n",
            "echo -e '\\033[1;36m[*] Installing core Ubuntu 24.04 developer tools...\\033[0m'\n",
            "DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \\\n",
            "  ca-certificates curl wget git nano vim htop tmux jq tree zip unzip \\\n",
            "  python3 python3-pip python3-venv nodejs npm build-essential \\\n",
            "  openssh-client net-tools iputils-ping dnsutils procps sudo less file\n",
            "echo -e '\\033[1;32m[OK] Ubuntu 24.04 LTS developer tools installed!\\033[0m'\n"
        )
        .as_bytes(),
        0o755,
    )?;

    // 6. Clean Termux + Ubuntu 24.04 shell profile & crisp mobile-friendly prompt.
    let profile_script = concat!(
        "export LANG=C.UTF-8\n",
        "export LC_ALL=C.UTF-8\n",
        "export TERM=${TERM:-xterm-256color}\n",
        "export COLORTERM=${COLORTERM:-truecolor}\n",
        "export PROMPT_DIRTRIM=2\n",
        "export PATH=\"/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/opt/singularity/bin\"\n",
        "alias ls='ls --color=auto'\n",
        "alias ll='ls -alFh --color=auto'\n",
        "alias la='ls -A --color=auto'\n",
        "alias grep='grep --color=auto'\n",
        "if [ -n \"$PS1\" ]; then\n",
        "  PS1='\\[\\e[1;32m\\]ubuntu@24.04\\[\\e[0m\\]:\\[\\e[1;34m\\]\\w\\[\\e[0m\\]\\$ '\n",
        "  if [ -z \"$SINGULARITY_MOTD_SHOWN\" ]; then\n",
        "    export SINGULARITY_MOTD_SHOWN=1\n",
        "    printf '\\033[1;37mWelcome to Ubuntu 24.04 LTS (Noble Numbat)\\033[0m\\n'\n",
        "    printf '\\033[0;90mSingularity Termux Shell · PRoot Linux container\\033[0m\\n'\n",
        "    printf '\\033[0;37m * Install any Ubuntu package: \\033[1;36msudo apt update && sudo apt install <pkg>\\033[0m\\n'\n",
        "    printf '\\033[0;37m * Full dev bundle (git/python/node/gcc/vim): \\033[1;36mubuntu-devtools\\033[0m\\n\\n'\n",
        "  fi\n",
        "fi\n"
    );
    write_file_atomic(
        &rootfs.join("etc/profile.d/singularity.sh"),
        profile_script.as_bytes(),
        0o644,
    )?;

    let root_bashrc = rootfs.join("root/.bashrc");
    let existing = fs::read_to_string(&root_bashrc).unwrap_or_default();
    if !existing.contains("/etc/profile.d/singularity.sh") {
        let mut updated = existing;
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(
            "if [ -r /etc/profile.d/singularity.sh ]; then\n  . /etc/profile.d/singularity.sh\nfi\n",
        );
        write_file_atomic(&root_bashrc, updated.as_bytes(), 0o644)?;
    }

    Ok(())
}

fn collect_android_process_gids() -> Vec<u32> {
    let mut gids: Vec<u32> = vec![1015, 1028, 1077, 3003, 3004, 9997, 9998, 9999, 50000];
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line
                .strip_prefix("Groups:")
                .or_else(|| line.strip_prefix("Gid:"))
            {
                for tok in rest.split_whitespace() {
                    if let Ok(gid) = tok.parse::<u32>() {
                        if gid > 0 {
                            gids.push(gid);
                        }
                    }
                }
            }
        }
    }
    gids.sort_unstable();
    gids.dedup();
    gids
}

fn android_gid_name(gid: u32) -> String {
    match gid {
        1015 => "aid_sdcard_rw".to_string(),
        1028 => "aid_sdcard_r".to_string(),
        1077 => "aid_ext_data_rw".to_string(),
        3003 => "aid_inet".to_string(),
        3004 => "aid_net_raw".to_string(),
        9997 => "aid_everybody".to_string(),
        9998 => "aid_misc".to_string(),
        9999 => "aid_nobody".to_string(),
        other => format!("aid_g{other}"),
    }
}

fn seed_android_groups_into_etc_group(rootfs: &Path) -> Result<()> {
    let gids = collect_android_process_gids();
    seed_android_groups_with_gids(rootfs, &gids)
}

fn seed_android_groups_with_gids(rootfs: &Path, gids: &[u32]) -> Result<()> {
    let group_path = rootfs.join("etc/group");
    let existing = fs::read_to_string(&group_path).unwrap_or_default();
    let mut present_gids = std::collections::HashSet::<u32>::new();
    let mut present_names = std::collections::HashSet::<String>::new();
    for line in existing.lines() {
        let mut parts = line.split(':');
        if let (Some(name), Some(_pw), Some(gid_str)) = (parts.next(), parts.next(), parts.next()) {
            present_names.insert(name.to_string());
            if let Ok(gid) = gid_str.trim().parse::<u32>() {
                present_gids.insert(gid);
            }
        }
    }

    let mut additions = String::new();
    for &gid in gids {
        if gid == 0 || present_gids.contains(&gid) {
            continue;
        }
        let mut name = android_gid_name(gid);
        if present_names.contains(&name) {
            name = format!("aid_gid_{gid}");
        }
        present_gids.insert(gid);
        present_names.insert(name.clone());
        additions.push_str(&format!("{name}:x:{gid}:\n"));
    }

    if additions.is_empty() {
        return Ok(());
    }

    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(&additions);
    write_file_atomic(&group_path, updated.as_bytes(), 0o644)
}

/// Complete launch plan for spawning an interactive or one-shot Ubuntu 24.04 LTS shell
/// inside PRoot without leaking Android Bionic `LD_LIBRARY_PATH` into Ubuntu glibc binaries.
#[derive(Debug, Clone)]
pub struct ProotLaunchSpec {
    pub program: PathBuf,
    pub argv0: String,
    pub args: Vec<String>,
    pub env_overrides: Vec<(String, String)>,
    pub env_remove: Vec<String>,
}

pub fn build_ubuntu_proot_launch(
    config: &EngineConfig,
    cwd: &Path,
    command: Option<&str>,
) -> Option<ProotLaunchSpec> {
    let proot_bin = config.proot_binary()?;
    if !is_rootfs_ready(&config.ubuntu_rootfs_dir) {
        return None;
    }

    let rootfs = &config.ubuntu_rootfs_dir;
    let _ = seed_android_groups_into_etc_group(rootfs);
    let proc_dir = &config.ubuntu_proc_dir;
    let shm_dir = config.tmp_dir.join("shm");
    let _ = fs::create_dir_all(&shm_dir);

    let mut args: Vec<String> = vec![
        "--link2symlink".to_string(),
        "--kill-on-exit".to_string(),
        "-0".to_string(),
        "-r".to_string(),
        rootfs.to_string_lossy().into_owned(),
        "-b".to_string(),
        "/dev".to_string(),
        "-b".to_string(),
        "/dev/urandom:/dev/random".to_string(),
        "-b".to_string(),
        "/proc".to_string(),
        "-b".to_string(),
        "/sys".to_string(),
        "-b".to_string(),
        format!("{}:/tmp", config.tmp_dir.display()),
        "-b".to_string(),
        format!("{}:/dev/shm", shm_dir.display()),
        "-b".to_string(),
        format!("{}:/opt/singularity/bin", config.bin_dir.display()),
    ];

    for (host_name, guest_path) in [
        ("stat", "/proc/stat"),
        ("loadavg", "/proc/loadavg"),
        ("uptime", "/proc/uptime"),
        ("version", "/proc/version"),
        ("vmstat", "/proc/vmstat"),
    ] {
        let src = proc_dir.join(host_name);
        if src.is_file() {
            args.push("-b".to_string());
            args.push(format!("{}:{guest_path}", src.display()));
        }
    }

    // Bind default workspace and requested cwd at their exact paths so paths stay 1:1
    // across Singularity Agent, Files, Localhost Preview, and Ubuntu 24.04 Terminal.
    let ws = &config.default_workspace_dir;
    let ws_readable = ws.is_dir() && fs::read_dir(ws).is_ok();
    if ws_readable {
        let ws_s = ws.to_string_lossy().into_owned();
        args.push("-b".to_string());
        args.push(format!("{ws_s}:{ws_s}"));
        args.push("-b".to_string());
        args.push(format!("{ws_s}:/root/workspace"));
    }
    let cwd_readable = cwd.is_dir() && fs::read_dir(cwd).is_ok();
    if cwd_readable && cwd != ws {
        let cwd_s = cwd.to_string_lossy().into_owned();
        args.push("-b".to_string());
        args.push(format!("{cwd_s}:{cwd_s}"));
    }

    let sdcard = Path::new("/storage/emulated/0");
    if sdcard.is_dir() && fs::read_dir(sdcard).is_ok() {
        args.push("-b".to_string());
        args.push("/storage/emulated/0:/sdcard".to_string());
        args.push("-b".to_string());
        args.push("/storage/emulated/0:/storage/emulated/0".to_string());
    }

    // Use `/root/workspace` when opening the default workspace so the bash prompt stays a
    // crisp single line (`ubuntu@24.04:~/workspace# `) on narrow mobile screens while
    // writing to the exact same bind-mounted directory as `config.default_workspace_dir`.
    let guest_cwd = if ws_readable && cwd == ws {
        "/root/workspace".to_string()
    } else if cwd_readable {
        cwd.to_string_lossy().into_owned()
    } else if ws_readable {
        "/root/workspace".to_string()
    } else {
        "/root".to_string()
    };
    args.push("-w".to_string());
    args.push(guest_cwd);

    // `/usr/bin/env -i` guarantees Bionic LD_LIBRARY_PATH / PYTHONHOME / GOROOT
    // from the host Android sandbox NEVER leak into Ubuntu 24.04 glibc binaries.
    args.extend([
        "/usr/bin/env".to_string(),
        "-i".to_string(),
        "HOME=/root".to_string(),
        "USER=root".to_string(),
        "LOGNAME=root".to_string(),
        "TERM=xterm-256color".to_string(),
        "COLORTERM=truecolor".to_string(),
        "LANG=C.UTF-8".to_string(),
        "LC_ALL=C.UTF-8".to_string(),
        "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/opt/singularity/bin"
            .to_string(),
        format!(
            "SINGULARITY_WORKSPACE={}",
            config.default_workspace_dir.display()
        ),
    ]);

    if let Some(cmd_str) = command {
        args.push("DEBIAN_FRONTEND=noninteractive".to_string());
        args.push("/bin/bash".to_string());
        args.push("-lc".to_string());
        args.push(cmd_str.to_string());
    } else {
        args.push("/bin/bash".to_string());
        args.push("--login".to_string());
        args.push("-i".to_string());
    }

    let mut env_overrides = vec![
        (
            "PROOT_TMP_DIR".to_string(),
            config.tmp_dir.to_string_lossy().into_owned(),
        ),
        ("PROOT_NO_SECCOMP".to_string(), "1".to_string()),
        (
            "LD_LIBRARY_PATH".to_string(),
            config.native_lib_dir.to_string_lossy().into_owned(),
        ),
    ];
    if let Some(loader) = config.proot_loader_binary() {
        env_overrides.push((
            "PROOT_LOADER".to_string(),
            loader.to_string_lossy().into_owned(),
        ));
    }

    Some(ProotLaunchSpec {
        program: proot_bin,
        argv0: "proot".to_string(),
        args,
        env_overrides,
        env_remove: vec!["LD_PRELOAD".to_string()],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{generate_hex_token, EnginePathsInput};

    #[test]
    fn configures_ubuntu_rootfs_and_builds_clean_proot_spec() {
        let base = std::env::temp_dir().join(format!("singularity-ubuntu-{}", generate_hex_token(6)));
        let jni = base.join("jni");
        let prefix = base.join("prefix");
        let ws = base.join("ws");
        fs::create_dir_all(&jni).unwrap();
        fs::write(jni.join("libproot.so"), b"fake-proot").unwrap();
        fs::write(jni.join("libprootloader.so"), b"fake-loader").unwrap();

        let (cfg, _) = EngineConfig::initialize(EnginePathsInput {
            native_lib_dir: jni,
            prefix_dir: prefix,
            web_root_dir: base.join("web"),
            extensions_dir: base.join("ext"),
            default_workspace_dir: ws.clone(),
        })
        .unwrap();

        // Simulate extracted Ubuntu 24.04 rootfs
        let bash_dir = cfg.ubuntu_rootfs_dir.join("usr/bin");
        fs::create_dir_all(&bash_dir).unwrap();
        fs::write(bash_dir.join("bash"), b"#!/bin/sh\n").unwrap();
        fs::write(
            cfg.ubuntu_rootfs_dir.join(UBUNTU_READY_STAMP),
            b"ubuntu-24.04-ready:1\n",
        )
        .unwrap();

        configure_ubuntu_rootfs(&cfg).unwrap();
        assert!(cfg.ubuntu_rootfs_dir.join("etc/resolv.conf").is_file());
        assert!(cfg
            .ubuntu_rootfs_dir
            .join("etc/apt/apt.conf.d/99singularity-proot")
            .is_file());
        assert!(cfg.ubuntu_rootfs_dir.join("usr/sbin/policy-rc.d").is_file());
        assert!(cfg.ubuntu_rootfs_dir.join("usr/local/bin/sudo").is_file());
        assert!(cfg.ubuntu_rootfs_dir.join("usr/local/bin/ubuntu-devtools").is_file());
        assert!(cfg.ubuntu_proc_dir.join("stat").is_file());

        // Verify Android supplementary GIDs (e.g. 3003, 9997, 20702, 50702) are seeded
        // idempotently into /etc/group so `groups`/`sudo`/`su` emit zero warnings.
        seed_android_groups_with_gids(&cfg.ubuntu_rootfs_dir, &[3003, 9997, 20702, 50702]).unwrap();
        seed_android_groups_with_gids(&cfg.ubuntu_rootfs_dir, &[3003, 9997, 20702, 50702]).unwrap();
        let group_txt = fs::read_to_string(cfg.ubuntu_rootfs_dir.join("etc/group")).unwrap();
        assert!(group_txt.contains("aid_inet:x:3003:"));
        assert!(group_txt.contains("aid_everybody:x:9997:"));
        assert_eq!(group_txt.matches(":x:20702:").count(), 1);
        assert_eq!(group_txt.matches(":x:50702:").count(), 1);

        let sudo_txt = fs::read_to_string(cfg.ubuntu_rootfs_dir.join("usr/local/bin/sudo")).unwrap();
        assert!(sudo_txt.contains("\"$1\" = \"su\""));

        let profile_txt = fs::read_to_string(cfg.ubuntu_rootfs_dir.join("etc/profile.d/singularity.sh")).unwrap();
        assert!(profile_txt.contains("PROMPT_DIRTRIM=2"));

        let spec = build_ubuntu_proot_launch(&cfg, &ws, None).expect("proot launch spec");
        assert!(spec.args.contains(&"/root/workspace".to_string()));
        assert!(spec.args.contains(&"--link2symlink".to_string()));
        assert!(spec.args.contains(&"/usr/bin/env".to_string()));
        assert!(spec.args.contains(&"-i".to_string()));
        assert!(spec.args.contains(&"/bin/bash".to_string()));
        assert!(spec
            .env_overrides
            .iter()
            .any(|(k, v)| k == "PROOT_LOADER" && v.ends_with("libprootloader.so")));
        assert!(spec.env_remove.contains(&"LD_PRELOAD".to_string()));

        let cmd_spec =
            build_ubuntu_proot_launch(&cfg, &ws, Some("apt --version")).expect("proot cmd spec");
        assert!(cmd_spec.args.contains(&"-lc".to_string()));
        assert!(cmd_spec.args.contains(&"apt --version".to_string()));

        let _ = fs::remove_dir_all(&base);
    }
}
