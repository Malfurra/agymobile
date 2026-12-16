//! Singularity 1:1 Termux `pkg` / `apt` / `apt-get` / `dpkg` native package manager.
//!
//! Fetches official Termux `termux-main` package indices and `.deb` archives directly via
//! bundled `curl`, verifies SHA-256 digests, resolves dependencies recursively, unpacks
//! `.deb` (`ar` + `data.tar.{xz,gz,zst}`) into `$TERMUX_PREFIX` (`$PREFIX/usr`), rewrites
//! Termux symlinks and `#!` shebangs into the app sandbox prefix, and tracks installed
//! packages & file lists under `$SINGULARITY_PREFIX/var/lib/pkg/`.

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    env,
    fs::{self, File},
    io::{self, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    time::{Duration, SystemTime},
};

const TERMUX_HARDCODED_PREFIX: &str = "/data/data/com.termux/files/usr";
const INDEX_MAX_AGE_SECS: u64 = 24 * 60 * 60;

const TERMUX_MIRRORS: &[&str] = &[
    "https://packages-cf.termux.dev/apt/termux-main",
    "https://packages.termux.dev/apt/termux-main",
    "https://mirrors.kernel.org/termux/apt/termux-main",
];

/// Meta/system packages that only apply to the com.termux APK itself and should not
/// overwrite Singularity's native sandbox wrappers.
const SKIPPED_SYSTEM_PACKAGES: &[&str] = &[
    "apt",
    "dpkg",
    "gpgv",
    "libapt-pkg",
    "termux-am",
    "termux-am-socket",
    "termux-auth",
    "termux-core",
    "termux-exec",
    "termux-keyring",
    "termux-licenses",
    "termux-tools",
];

#[derive(Debug, Clone)]
struct PkgEnv {
    /// Termux usr prefix where `.deb` contents live (`$root_prefix/usr`).
    usr_dir: PathBuf,
    /// Bundled native bin symlinks (`$root_prefix/bin`).
    bundled_bin_dir: PathBuf,
    /// Native jniLibs directory (contains `libcurl_bin.so`, `libtar.so`, `libxz.so`, etc.).
    native_lib_dir: Option<PathBuf>,
    /// Package state directory (`$root_prefix/var/lib/pkg`).
    state_dir: PathBuf,
    installed_dir: PathBuf,
    cache_dir: PathBuf,
    index_path: PathBuf,
    mirror_path: PathBuf,
    tmp_dir: PathBuf,
    arch: String,
    ca_cert: Option<PathBuf>,
}

impl PkgEnv {
    fn from_env() -> Result<Self, String> {
        let root_prefix = env::var_os("SINGULARITY_PREFIX")
            .map(PathBuf::from)
            .or_else(|| {
                env::var_os("PREFIX").map(|p| {
                    let pb = PathBuf::from(p);
                    if pb.file_name().is_some_and(|n| n == "usr") {
                        pb.parent().map(Path::to_path_buf).unwrap_or(pb)
                    } else {
                        pb
                    }
                })
            })
            .ok_or_else(|| "PREFIX environment variable is not set".to_string())?;

        let usr_dir = env::var_os("TERMUX_PREFIX")
            .map(PathBuf::from)
            .unwrap_or_else(|| root_prefix.join("usr"));
        let bundled_bin_dir = root_prefix.join("bin");
        let native_lib_dir = env::var_os("SINGULARITY_NATIVE_LIB_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_dir());

        let state_dir = root_prefix.join("var/lib/pkg");
        let installed_dir = state_dir.join("installed");
        let cache_dir = state_dir.join("cache");
        let index_path = state_dir.join("Packages");
        let mirror_path = state_dir.join("mirror.txt");
        let tmp_dir = env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| root_prefix.join("tmp"));

        let arch = env::var("SINGULARITY_PKG_ARCH")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if cfg!(target_arch = "x86_64") {
                    "x86_64".to_string()
                } else if cfg!(target_arch = "arm") {
                    "arm".to_string()
                } else if cfg!(target_arch = "x86") {
                    "i686".to_string()
                } else {
                    "aarch64".to_string()
                }
            });

        let ca_cert = [
            usr_dir.join("etc/tls/cert.pem"),
            env::var_os("SSL_CERT_FILE").map(PathBuf::from).unwrap_or_default(),
            env::var_os("CURL_CA_BUNDLE").map(PathBuf::from).unwrap_or_default(),
            root_prefix.join("etc/agy/certs/ca-certificates.crt"),
        ]
        .into_iter()
        .find(|p| !p.as_os_str().is_empty() && p.is_file());

        for dir in [
            &usr_dir,
            &usr_dir.join("bin"),
            &usr_dir.join("lib"),
            &usr_dir.join("etc"),
            &usr_dir.join("share"),
            &state_dir,
            &installed_dir,
            &cache_dir,
            &tmp_dir,
        ] {
            fs::create_dir_all(dir)
                .map_err(|e| format!("Failed creating {}: {e}", dir.display()))?;
        }

        Ok(Self {
            usr_dir,
            bundled_bin_dir,
            native_lib_dir,
            state_dir,
            installed_dir,
            cache_dir,
            index_path,
            mirror_path,
            tmp_dir,
            arch,
            ca_cert,
        })
    }

    fn resolve_tool(&self, name: &str, native_so: Option<&str>) -> Option<PathBuf> {
        let candidates = [
            self.usr_dir.join("bin").join(name),
            self.bundled_bin_dir.join(name),
        ];
        for cand in candidates {
            if cand.is_file() {
                return Some(cand);
            }
        }
        if let (Some(native_dir), Some(so)) = (&self.native_lib_dir, native_so) {
            let p = native_dir.join(so);
            if p.is_file() {
                return Some(p);
            }
        }
        for sys in ["/usr/bin", "/bin", "/system/bin"] {
            let p = Path::new(sys).join(name);
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }

    fn apply_tool_env(&self, cmd: &mut Command) {
        let mut ld_parts = Vec::new();
        ld_parts.push(self.usr_dir.join("lib").to_string_lossy().into_owned());
        if let Some(native) = &self.native_lib_dir {
            ld_parts.push(native.to_string_lossy().into_owned());
        }
        if let Ok(existing) = env::var("LD_LIBRARY_PATH") {
            if !existing.is_empty() {
                ld_parts.push(existing);
            }
        }
        cmd.env("LD_LIBRARY_PATH", ld_parts.join(":"));
        cmd.env("TMPDIR", &self.tmp_dir);
        cmd.env_remove("LD_PRELOAD");
    }

    fn preferred_mirrors(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Ok(saved) = fs::read_to_string(&self.mirror_path) {
            let trimmed = saved.trim().trim_end_matches('/');
            if trimmed.starts_with("https://") {
                out.push(trimmed.to_string());
            }
        }
        for &m in TERMUX_MIRRORS {
            if !out.iter().any(|x| x == m) {
                out.push(m.to_string());
            }
        }
        out
    }

    fn save_working_mirror(&self, mirror: &str) {
        let _ = fs::write(&self.mirror_path, format!("{}\n", mirror.trim_end_matches('/')));
    }

    fn download_file(&self, url: &str, dest: &Path, show_progress: bool) -> Result<(), String> {
        let curl = self
            .resolve_tool("curl", Some("libcurl_bin.so"))
            .ok_or_else(|| "curl binary not found in Termux sandbox".to_string())?;
        let part = dest.with_extension("part");
        let _ = fs::remove_file(&part);

        let mut cmd = Command::new(&curl);
        self.apply_tool_env(&mut cmd);
        // Talk directly over Android's network without local Singularity HTTP CONNECT proxy overhead.
        for var in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy", "ALL_PROXY", "all_proxy"] {
            cmd.env_remove(var);
        }
        cmd.arg("--fail")
            .arg("--location")
            .arg("--retry")
            .arg("2")
            .arg("--retry-delay")
            .arg("1")
            .arg("--connect-timeout")
            .arg("15")
            .arg("--user-agent")
            .arg("Singularity-Termux-pkg/1.0");
        if let Some(ca) = &self.ca_cert {
            cmd.arg("--cacert").arg(ca);
        }
        if show_progress {
            cmd.arg("--progress-bar");
        } else {
            cmd.arg("--silent").arg("--show-error");
        }
        cmd.arg("-o").arg(&part).arg(url);
        cmd.stdin(Stdio::null());
        if show_progress {
            cmd.stdout(Stdio::inherit()).stderr(Stdio::inherit());
            let status = cmd
                .status()
                .map_err(|e| format!("Failed invoking curl: {e}"))?;
            if !status.success() {
                let _ = fs::remove_file(&part);
                return Err(format!("Download failed (curl exit {:?}) for {url}", status.code()));
            }
        } else {
            let output = cmd
                .output()
                .map_err(|e| format!("Failed invoking curl: {e}"))?;
            if !output.status.success() {
                let _ = fs::remove_file(&part);
                let err = String::from_utf8_lossy(&output.stderr);
                return Err(format!(
                    "Download failed (curl exit {:?}): {}",
                    output.status.code(),
                    err.trim()
                ));
            }
        }

        fs::rename(&part, dest)
            .map_err(|e| format!("Failed finalizing download {}: {e}", dest.display()))?;
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct RepoPackage {
    name: String,
    version: String,
    arch: String,
    filename: String,
    size: u64,
    installed_size_kb: u64,
    sha256: String,
    depends_raw: String,
    pre_depends_raw: String,
    description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InstalledRecord {
    name: String,
    version: String,
    arch: String,
    installed_size_kb: u64,
    #[serde(default)]
    depends: Vec<String>,
    #[serde(default)]
    files: Vec<String>,
}

struct RepoIndex {
    packages: BTreeMap<String, RepoPackage>,
    provides: HashMap<String, Vec<String>>,
}

impl RepoIndex {
    fn parse(raw: &str) -> Self {
        let mut packages = BTreeMap::new();
        let mut provides: HashMap<String, Vec<String>> = HashMap::new();

        for block in raw.split("\n\n") {
            let block = block.trim();
            if block.is_empty() {
                continue;
            }
            let mut fields: HashMap<String, String> = HashMap::new();
            let mut last_key: Option<String> = None;
            for line in block.lines() {
                if let Some(rest) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
                    if let Some(k) = &last_key {
                        if let Some(v) = fields.get_mut(k) {
                            v.push('\n');
                            v.push_str(rest);
                        }
                    }
                    continue;
                }
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim().to_ascii_lowercase();
                    fields.insert(key.clone(), v.trim().to_string());
                    last_key = Some(key);
                }
            }

            let Some(name) = fields.remove("package").filter(|s| !s.is_empty()) else {
                continue;
            };
            let version = fields.remove("version").unwrap_or_default();
            let arch = fields.remove("architecture").unwrap_or_else(|| "all".to_string());
            let filename = fields.remove("filename").unwrap_or_default();
            if filename.is_empty() {
                continue;
            }
            let size = fields
                .remove("size")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let installed_size_kb = fields
                .remove("installed-size")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let sha256 = fields.remove("sha256").unwrap_or_default();
            let depends_raw = fields.remove("depends").unwrap_or_default();
            let pre_depends_raw = fields.remove("pre-depends").unwrap_or_default();
            let provides_raw = fields.remove("provides").unwrap_or_default();
            let description = fields.remove("description").unwrap_or_default();

            for prov in parse_simple_names(&provides_raw) {
                provides.entry(prov).or_default().push(name.clone());
            }

            packages.insert(
                name.clone(),
                RepoPackage {
                    name,
                    version,
                    arch,
                    filename,
                    size,
                    installed_size_kb,
                    sha256,
                    depends_raw,
                    pre_depends_raw,
                    description,
                },
            );
        }

        Self { packages, provides }
    }

    fn resolve_name(&self, raw: &str) -> Option<String> {
        let query = raw.trim();
        if self.packages.contains_key(query) {
            return Some(query.to_string());
        }
        let alias = match query {
            "python3" | "py" => Some("python"),
            "node" => Some("nodejs-lts"),
            "go" => Some("golang"),
            "ssh" => Some("openssh"),
            "gcc" | "g++" => Some("clang"),
            "rg" => Some("ripgrep"),
            "fd" => Some("fd"),
            "ping" => Some("inetutils"),
            "netstat" | "ifconfig" => Some("net-tools"),
            "dig" | "nslookup" => Some("dnsutils"),
            _ => None,
        };
        if let Some(mapped) = alias {
            if self.packages.contains_key(mapped) {
                return Some(mapped.to_string());
            }
        }
        if let Some(providers) = self.provides.get(query) {
            if let Some(first) = providers.first() {
                return Some(first.clone());
            }
        }
        None
    }

    fn resolve_install_plan(
        &self,
        requested: &[String],
        installed: &BTreeMap<String, InstalledRecord>,
        reinstall: bool,
    ) -> Result<Vec<RepoPackage>, String> {
        let mut queue: VecDeque<String> = VecDeque::new();
        let mut visited: HashSet<String> = HashSet::new();
        let mut plan: Vec<RepoPackage> = Vec::new();
        let mut explicit_set: HashSet<String> = HashSet::new();

        for req in requested {
            let resolved = self
                .resolve_name(req)
                .ok_or_else(|| format!("E: Unable to locate package {req}"))?;
            explicit_set.insert(resolved.clone());
            if visited.insert(resolved.clone()) {
                queue.push_back(resolved);
            }
        }

        while let Some(name) = queue.pop_front() {
            if SKIPPED_SYSTEM_PACKAGES.contains(&name.as_str()) {
                continue;
            }
            let Some(pkg) = self.packages.get(&name) else {
                continue;
            };
            let is_explicit = explicit_set.contains(&name);
            let already = installed.get(&name);
            let needs_install = match already {
                None => true,
                Some(rec) => (reinstall && is_explicit) || (is_explicit && rec.version != pkg.version),
            };

            let dep_groups = parse_dep_groups(&pkg.pre_depends_raw)
                .into_iter()
                .chain(parse_dep_groups(&pkg.depends_raw));
            for alts in dep_groups {
                if alts.iter().any(|a| SKIPPED_SYSTEM_PACKAGES.contains(&a.as_str())) {
                    continue;
                }
                if alts.iter().any(|a| installed.contains_key(a)) {
                    continue;
                }
                let chosen = alts
                    .iter()
                    .find_map(|a| self.resolve_name(a))
                    .filter(|c| !SKIPPED_SYSTEM_PACKAGES.contains(&c.as_str()));
                if let Some(dep_name) = chosen {
                    if visited.insert(dep_name.clone()) {
                        queue.push_back(dep_name);
                    }
                }
            }

            if needs_install {
                plan.push(pkg.clone());
            }
        }

        // Install dependencies before explicit packages for clean runtime availability.
        plan.sort_by_key(|p| usize::from(explicit_set.contains(&p.name)));
        Ok(plan)
    }
}

fn parse_simple_names(raw: &str) -> Vec<String> {
    raw.split(',')
        .filter_map(|item| {
            let name = item.split('(').next()?.split(':').next()?.trim();
            (!name.is_empty()).then(|| name.to_string())
        })
        .collect()
}

fn parse_dep_groups(raw: &str) -> Vec<Vec<String>> {
    raw.split(',')
        .filter_map(|group| {
            let alts: Vec<String> = group
                .split('|')
                .filter_map(|alt| {
                    let name = alt.split('(').next()?.split(':').next()?.trim();
                    (!name.is_empty()).then(|| name.to_string())
                })
                .collect();
            (!alts.is_empty()).then_some(alts)
        })
        .collect()
}

fn load_installed(env: &PkgEnv) -> BTreeMap<String, InstalledRecord> {
    let mut map = BTreeMap::new();
    let Ok(entries) = fs::read_dir(&env.installed_dir) else {
        return map;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(rec) = serde_json::from_str::<InstalledRecord>(&raw) {
                map.insert(rec.name.clone(), rec);
            }
        }
    }
    map
}

fn save_installed(env: &PkgEnv, rec: &InstalledRecord) -> Result<(), String> {
    let dest = env.installed_dir.join(format!("{}.json", rec.name));
    let data = serde_json::to_vec_pretty(rec)
        .map_err(|e| format!("Failed serializing installed record: {e}"))?;
    fs::write(&dest, data).map_err(|e| format!("Failed writing {}: {e}", dest.display()))
}

fn is_index_stale(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return true;
    };
    if meta.len() < 1024 {
        return true;
    }
    let Ok(modified) = meta.modified() else {
        return true;
    };
    let Ok(age) = SystemTime::now().duration_since(modified) else {
        return false;
    };
    age > Duration::from_secs(INDEX_MAX_AGE_SECS)
}

fn cmd_update(env: &PkgEnv, quiet_mirrors: bool) -> Result<RepoIndex, String> {
    if !quiet_mirrors {
        println!("Testing the available mirrors:");
    }
    let gz_path = env.state_dir.join("Packages.gz");
    let mut last_err = String::from("No mirrors reachable");

    for mirror in env.preferred_mirrors() {
        let url = format!("{mirror}/dists/stable/main/binary-{}/Packages.gz", env.arch);
        if !quiet_mirrors {
            println!("Hit:1 {mirror} stable InRelease");
        }
        match env.download_file(&url, &gz_path, false) {
            Ok(()) => {
                let gz_file = File::open(&gz_path)
                    .map_err(|e| format!("Failed opening {}: {e}", gz_path.display()))?;
                let mut decoder = GzDecoder::new(BufReader::new(gz_file));
                let mut text = String::new();
                decoder
                    .read_to_string(&mut text)
                    .map_err(|e| format!("Failed decompressing Packages.gz: {e}"))?;
                let tmp_idx = env.index_path.with_extension("tmp");
                fs::write(&tmp_idx, text.as_bytes())
                    .map_err(|e| format!("Failed writing package index: {e}"))?;
                fs::rename(&tmp_idx, &env.index_path)
                    .map_err(|e| format!("Failed activating package index: {e}"))?;
                let _ = fs::remove_file(&gz_path);
                env.save_working_mirror(&mirror);

                let idx = RepoIndex::parse(&text);
                println!("Reading package lists... Done");
                println!("Building dependency tree... Done");
                println!(
                    "\x1b[1;32m{}\x1b[0m packages available in termux-main ({}).",
                    idx.packages.len(),
                    env.arch
                );
                return Ok(idx);
            }
            Err(err) => {
                last_err = err;
            }
        }
    }

    Err(format!("E: Failed to update Termux package lists: {last_err}"))
}

fn load_or_update_index(env: &PkgEnv) -> Result<RepoIndex, String> {
    if is_index_stale(&env.index_path) {
        return cmd_update(env, false);
    }
    let raw = fs::read_to_string(&env.index_path)
        .map_err(|e| format!("Failed reading cached Packages index: {e}"))?;
    Ok(RepoIndex::parse(&raw))
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("Failed opening {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("Read error: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Parses a Debian `.deb` `ar` archive purely in Rust and extracts the `data.tar.*` member
/// into `out_dir`, returning `(member_name, extracted_path)`.
fn extract_deb_data_member(deb_path: &Path, out_dir: &Path) -> Result<(String, PathBuf), String> {
    let mut f = File::open(deb_path)
        .map_err(|e| format!("Failed opening {}: {e}", deb_path.display()))?;
    let mut magic = [0u8; 8];
    f.read_exact(&mut magic)
        .map_err(|e| format!("Invalid .deb archive {}: {e}", deb_path.display()))?;
    if &magic != b"!<arch>\n" {
        return Err(format!("{} is not a valid Debian ar archive", deb_path.display()));
    }

    let mut hdr = [0u8; 60];
    loop {
        match f.read_exact(&mut hdr) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(format!("No data.tar.* member found in {}", deb_path.display()));
            }
            Err(err) => return Err(format!("Error reading .deb header: {err}")),
        }
        if &hdr[58..60] != b"`\n" {
            return Err("Corrupt ar member header terminator in .deb".to_string());
        }
        let name_raw = String::from_utf8_lossy(&hdr[0..16]);
        let name = name_raw.trim().trim_end_matches('/').to_string();
        let size_str = String::from_utf8_lossy(&hdr[48..58]);
        let size: u64 = size_str
            .trim()
            .parse()
            .map_err(|_| format!("Invalid ar member size '{size_str}'"))?;

        if name.starts_with("data.tar") {
            let out_path = out_dir.join(&name);
            let mut out = File::create(&out_path)
                .map_err(|e| format!("Failed creating {}: {e}", out_path.display()))?;
            let mut limited = (&mut f).take(size);
            io::copy(&mut limited, &mut out)
                .map_err(|e| format!("Failed extracting {name}: {e}"))?;
            return Ok((name, out_path));
        }

        // Skip non-data member + optional 1-byte even alignment pad.
        let skip = size + (size & 1);
        io::copy(&mut (&mut f).take(skip), &mut io::sink())
            .map_err(|e| format!("Failed skipping ar member {name}: {e}"))?;
    }
}

fn unpack_data_tar(env: &PkgEnv, member_name: &str, tar_path: &Path, stage_dir: &Path) -> Result<(), String> {
    let tar_bin = env
        .resolve_tool("tar", Some("libtar.so"))
        .ok_or_else(|| "tar binary not found in Termux sandbox".to_string())?;

    let mut cmd = Command::new(&tar_bin);
    env.apply_tool_env(&mut cmd);
    cmd.arg("--no-same-owner")
        .arg("--delay-directory-restore");

    if member_name.ends_with(".xz") {
        if let Some(xz) = env.resolve_tool("xz", Some("libxz.so")) {
            cmd.arg(format!("--use-compress-program={}", xz.display()));
        } else {
            cmd.arg("-J");
        }
    } else if member_name.ends_with(".gz") {
        if let Some(gz) = env.resolve_tool("gzip", Some("libgzip.so")) {
            cmd.arg(format!("--use-compress-program={}", gz.display()));
        } else {
            cmd.arg("-z");
        }
    } else if member_name.ends_with(".zst") {
        if let Some(zstd) = env.resolve_tool("zstd", Some("libzstd_bin.so")) {
            cmd.arg(format!("--use-compress-program={} -d", zstd.display()));
        } else {
            return Err("zstd decompressor not available for data.tar.zst".to_string());
        }
    }

    cmd.arg("-xf").arg(tar_path).arg("-C").arg(stage_dir);
    let out = cmd
        .output()
        .map_err(|e| format!("Failed running tar: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "tar extraction failed (exit {:?}): {}",
            out.status.code(),
            stderr.trim()
        ));
    }
    Ok(())
}

/// Rewrites Termux hardcoded `#!` shebangs (`/data/data/com.termux/files/usr/...`) in plain
/// text scripts so Python/Node/Perl/Shell scripts run natively under `$PREFIX/usr`.
fn rewrite_script_shebang(content: &[u8], usr_prefix: &str, bundled_bin: &str) -> Option<Vec<u8>> {
    if !content.starts_with(b"#!") {
        return None;
    }
    let line_end = content.iter().position(|&b| b == b'\n').unwrap_or(content.len());
    let first_line = std::str::from_utf8(&content[..line_end]).ok()?;
    if first_line.contains('\0') {
        return None;
    }
    let replaced = if first_line.contains(TERMUX_HARDCODED_PREFIX) {
        first_line.replace(TERMUX_HARDCODED_PREFIX, usr_prefix)
    } else if let Some(rest) = first_line.strip_prefix("#!/usr/bin/env ") {
        format!("#!{bundled_bin}/env {rest}")
    } else if first_line == "#!/bin/sh" || first_line == "#!/usr/bin/sh" {
        format!("#!{bundled_bin}/sh")
    } else if first_line == "#!/bin/bash" || first_line == "#!/usr/bin/bash" {
        format!("#!{bundled_bin}/bash")
    } else {
        return None;
    };
    if replaced == first_line {
        return None;
    }
    let mut out = Vec::with_capacity(content.len() + 64);
    out.extend_from_slice(replaced.as_bytes());
    out.extend_from_slice(&content[line_end..]);
    Some(out)
}

fn merge_staged_tree(
    src_root: &Path,
    dst_root: &Path,
    usr_prefix_str: &str,
    bundled_bin_str: &str,
    recorded_files: &mut Vec<String>,
) -> Result<(), String> {
    merge_dir_recursive(
        src_root,
        src_root,
        dst_root,
        usr_prefix_str,
        bundled_bin_str,
        recorded_files,
    )
}

fn merge_dir_recursive(
    base_src: &Path,
    cur_src: &Path,
    dst_root: &Path,
    usr_prefix_str: &str,
    bundled_bin_str: &str,
    recorded_files: &mut Vec<String>,
) -> Result<(), String> {
    let entries = fs::read_dir(cur_src)
        .map_err(|e| format!("Failed reading staged dir {}: {e}", cur_src.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Dir entry error: {e}"))?;
        let src_path = entry.path();
        let rel = src_path
            .strip_prefix(base_src)
            .map_err(|e| format!("Strip prefix error: {e}"))?;
        let dst_path = dst_root.join(rel);
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let meta = fs::symlink_metadata(&src_path)
            .map_err(|e| format!("Stat error on {}: {e}", src_path.display()))?;

        if meta.file_type().is_symlink() {
            let target = fs::read_link(&src_path)
                .map_err(|e| format!("Readlink failed on {}: {e}", src_path.display()))?;
            let target_str = target.to_string_lossy();
            let rewritten = if target_str.starts_with(TERMUX_HARDCODED_PREFIX) {
                PathBuf::from(target_str.replacen(TERMUX_HARDCODED_PREFIX, usr_prefix_str, 1))
            } else {
                target
            };
            if let Some(parent) = dst_path.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
            }
            if dst_path.symlink_metadata().is_ok() {
                let _ = fs::remove_file(&dst_path);
            }
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&rewritten, &dst_path).map_err(|e| {
                    format!("symlink {} -> {}: {e}", dst_path.display(), rewritten.display())
                })?;
            }
            #[cfg(not(unix))]
            let _ = &rewritten;
            recorded_files.push(rel_str);
            continue;
        }

        if meta.is_dir() {
            fs::create_dir_all(&dst_path)
                .map_err(|e| format!("Failed creating dir {}: {e}", dst_path.display()))?;
            merge_dir_recursive(
                base_src,
                &src_path,
                dst_root,
                usr_prefix_str,
                bundled_bin_str,
                recorded_files,
            )?;
            continue;
        }

        if let Some(parent) = dst_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        if dst_path.symlink_metadata().is_ok() {
            let _ = fs::remove_file(&dst_path);
        }

        let is_script_dir = rel_str.starts_with("bin/")
            || rel_str.starts_with("libexec/")
            || rel_str.starts_with("sbin/");
        let mut wrote_rewritten = false;
        if is_script_dir && meta.len() <= 512 * 1024 {
            if let Ok(bytes) = fs::read(&src_path) {
                if let Some(patched) = rewrite_script_shebang(&bytes, usr_prefix_str, bundled_bin_str)
                {
                    fs::write(&dst_path, patched)
                        .map_err(|e| format!("Failed writing {}: {e}", dst_path.display()))?;
                    wrote_rewritten = true;
                }
            }
        }
        if !wrote_rewritten {
            if fs::rename(&src_path, &dst_path).is_err() {
                fs::copy(&src_path, &dst_path)
                    .map_err(|e| format!("Failed copying {}: {e}", dst_path.display()))?;
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = meta.permissions().mode();
            let _ = fs::set_permissions(&dst_path, fs::Permissions::from_mode(mode));
        }
        recorded_files.push(rel_str);
    }
    Ok(())
}

fn install_single_deb(
    env: &PkgEnv,
    deb_path: &Path,
    pkg_name: &str,
    pkg_version: &str,
    pkg_arch: &str,
    installed_size_kb: u64,
    depends: Vec<String>,
) -> Result<(), String> {
    let stage = env
        .tmp_dir
        .join(format!("pkg-stage-{pkg_name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(&stage).map_err(|e| format!("Failed creating staging dir: {e}"))?;

    let result = (|| -> Result<(), String> {
        let (member_name, data_tar_path) = extract_deb_data_member(deb_path, &stage)?;
        let unpack_dir = stage.join("root");
        fs::create_dir_all(&unpack_dir).map_err(|e| format!("Failed creating unpack dir: {e}"))?;
        unpack_data_tar(env, &member_name, &data_tar_path, &unpack_dir)?;

        let termux_sub = unpack_dir.join("data/data/com.termux/files/usr");
        let src_tree = if termux_sub.is_dir() {
            termux_sub
        } else if unpack_dir.join("usr").is_dir() {
            unpack_dir.join("usr")
        } else {
            unpack_dir.clone()
        };

        let usr_str = env.usr_dir.to_string_lossy().into_owned();
        let bin_str = env.bundled_bin_dir.to_string_lossy().into_owned();
        let mut recorded_files = Vec::new();
        merge_staged_tree(&src_tree, &env.usr_dir, &usr_str, &bin_str, &mut recorded_files)?;
        apply_post_install_helpers(env, pkg_name, &mut recorded_files);

        save_installed(
            env,
            &InstalledRecord {
                name: pkg_name.to_string(),
                version: pkg_version.to_string(),
                arch: pkg_arch.to_string(),
                installed_size_kb,
                depends,
                files: recorded_files,
            },
        )?;
        Ok(())
    })();

    let _ = fs::remove_dir_all(&stage);
    result
}

fn apply_post_install_helpers(env: &PkgEnv, pkg_name: &str, recorded: &mut Vec<String>) {
    #[cfg(unix)]
    {
        let bin = env.usr_dir.join("bin");
        if pkg_name == "python" {
            let py = bin.join("python");
            let py3 = bin.join("python3");
            if py.exists() && !py3.exists() {
                if std::os::unix::fs::symlink("python", &py3).is_ok() {
                    recorded.push("bin/python3".to_string());
                }
            }
        }
        if pkg_name == "golang" {
            let go_bin = env.usr_dir.join("lib/go/bin/go");
            let link = bin.join("go");
            if go_bin.is_file() && !link.exists() {
                if std::os::unix::fs::symlink("../lib/go/bin/go", &link).is_ok() {
                    recorded.push("bin/go".to_string());
                }
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (env, pkg_name, recorded);
}

fn confirm_prompt(yes_flag: bool) -> bool {
    if yes_flag {
        return true;
    }
    print!("Do you want to continue? [Y/n] ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    if io::stdin().read_line(&mut line).is_err() {
        return true;
    }
    let ans = line.trim().to_ascii_lowercase();
    ans.is_empty() || ans == "y" || ans == "yes"
}

fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} kB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn cmd_install(
    env: &PkgEnv,
    names: &[String],
    yes_flag: bool,
    reinstall: bool,
) -> Result<(), String> {
    if names.is_empty() {
        return Err("Usage: pkg install [-y] <package> [package2 ...]".to_string());
    }
    let idx = load_or_update_index(env)?;
    let installed = load_installed(env);
    let plan = idx.resolve_install_plan(names, &installed, reinstall)?;

    if plan.is_empty() {
        for n in names {
            let resolved = idx.resolve_name(n).unwrap_or_else(|| n.clone());
            if let Some(rec) = installed.get(&resolved) {
                println!("{resolved} is already the newest version ({}).", rec.version);
            }
        }
        println!("0 upgraded, 0 newly installed, 0 to remove.");
        return Ok(());
    }

    let total_download: u64 = plan.iter().map(|p| p.size).sum();
    let total_installed_bytes: u64 = plan.iter().map(|p| p.installed_size_kb * 1024).sum();
    let list_str: Vec<&str> = plan.iter().map(|p| p.name.as_str()).collect();
    println!("The following NEW/UPDATED packages will be installed:");
    println!("  {}", list_str.join(" "));
    println!(
        "{} package(s) to install/upgrade.",
        plan.len()
    );
    println!("Need to get {} of archives.", format_size(total_download));
    println!(
        "After this operation, {} of additional disk space will be used.",
        format_size(total_installed_bytes)
    );

    if !confirm_prompt(yes_flag) {
        println!("Abort.");
        return Ok(());
    }

    let mirrors = env.preferred_mirrors();
    let mut downloaded: Vec<(RepoPackage, PathBuf)> = Vec::with_capacity(plan.len());
    for (i, pkg) in plan.iter().enumerate() {
        let deb_name = Path::new(&pkg.filename)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&pkg.name);
        let deb_dest = env.cache_dir.join(deb_name);

        let cache_valid = deb_dest.is_file()
            && (pkg.sha256.is_empty()
                || sha256_file(&deb_dest)
                    .map(|h| h.eq_ignore_ascii_case(&pkg.sha256))
                    .unwrap_or(false));

        if !cache_valid {
            let mut ok = false;
            let mut last_err = String::new();
            for mirror in &mirrors {
                let url = format!("{mirror}/{}", pkg.filename.trim_start_matches('/'));
                println!(
                    "Get:{} {mirror} {} {} [{}]",
                    i + 1,
                    pkg.name,
                    pkg.version,
                    format_size(pkg.size)
                );
                match env.download_file(&url, &deb_dest, true) {
                    Ok(()) => {
                        if !pkg.sha256.is_empty() {
                            let actual = sha256_file(&deb_dest)?;
                            if !actual.eq_ignore_ascii_case(&pkg.sha256) {
                                let _ = fs::remove_file(&deb_dest);
                                last_err = format!(
                                    "SHA256 mismatch for {} (expected {}, got {actual})",
                                    pkg.name, pkg.sha256
                                );
                                continue;
                            }
                        }
                        env.save_working_mirror(mirror);
                        ok = true;
                        break;
                    }
                    Err(e) => {
                        last_err = e;
                    }
                }
            }
            if !ok {
                return Err(format!("E: Failed to fetch {}: {last_err}", pkg.name));
            }
        }
        downloaded.push((pkg.clone(), deb_dest));
    }

    for (pkg, deb_path) in &downloaded {
        println!("Unpacking {} ({}) ...", pkg.name, pkg.version);
        let deps = parse_simple_names(&pkg.depends_raw);
        install_single_deb(
            env,
            deb_path,
            &pkg.name,
            &pkg.version,
            &pkg.arch,
            pkg.installed_size_kb,
            deps,
        )?;
        println!("Setting up {} ({}) ...", pkg.name, pkg.version);
    }

    println!(
        "\x1b[1;32mDone.\x1b[0m Installed {} package(s) into {}.",
        downloaded.len(),
        env.usr_dir.display()
    );
    Ok(())
}

fn cmd_upgrade(env: &PkgEnv, yes_flag: bool) -> Result<(), String> {
    let idx = cmd_update(env, false)?;
    let installed = load_installed(env);
    let outdated: Vec<String> = installed
        .iter()
        .filter_map(|(name, rec)| {
            let repo = idx.packages.get(name)?;
            (repo.version != rec.version).then(|| name.clone())
        })
        .collect();
    if outdated.is_empty() {
        println!("All packages are up to date.");
        return Ok(());
    }
    cmd_install(env, &outdated, yes_flag, true)
}

fn cmd_uninstall(env: &PkgEnv, names: &[String], yes_flag: bool) -> Result<(), String> {
    if names.is_empty() {
        return Err("Usage: pkg uninstall [-y] <package> [package2 ...]".to_string());
    }
    let installed = load_installed(env);
    let mut targets = Vec::new();
    for name in names {
        if let Some(rec) = installed.get(name) {
            targets.push(rec.clone());
        } else {
            eprintln!("Package '{name}' is not installed, so not removed.");
        }
    }
    if targets.is_empty() {
        return Ok(());
    }
    println!("The following packages will be REMOVED:");
    println!(
        "  {}",
        targets
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    );
    if !confirm_prompt(yes_flag) {
        println!("Abort.");
        return Ok(());
    }

    for rec in &targets {
        println!("Removing {} ({}) ...", rec.name, rec.version);
        let mut dirs: BTreeSet<PathBuf> = BTreeSet::new();
        for rel in &rec.files {
            let full = env.usr_dir.join(rel);
            if full.symlink_metadata().is_ok() {
                let _ = fs::remove_file(&full);
            }
            if let Some(parent) = full.parent() {
                if parent != env.usr_dir {
                    dirs.insert(parent.to_path_buf());
                }
            }
        }
        // Best-effort prune empty directories deepest-first.
        let mut dir_vec: Vec<PathBuf> = dirs.into_iter().collect();
        dir_vec.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
        for d in dir_vec {
            let _ = fs::remove_dir(&d);
        }
        let _ = fs::remove_file(env.installed_dir.join(format!("{}.json", rec.name)));
    }
    Ok(())
}

fn cmd_search(env: &PkgEnv, query_parts: &[String]) -> Result<(), String> {
    if query_parts.is_empty() {
        return Err("Usage: pkg search <query>".to_string());
    }
    let idx = load_or_update_index(env)?;
    let installed = load_installed(env);
    let q = query_parts.join(" ").to_ascii_lowercase();
    let mut count = 0usize;
    for pkg in idx.packages.values() {
        let first_desc = pkg.description.lines().next().unwrap_or("");
        if pkg.name.to_ascii_lowercase().contains(&q)
            || pkg.description.to_ascii_lowercase().contains(&q)
        {
            let tag = if installed.contains_key(&pkg.name) {
                " \x1b[1;36m[installed]\x1b[0m"
            } else {
                ""
            };
            println!(
                "\x1b[1;32m{}\x1b[0m/stable {} {}{}",
                pkg.name, pkg.version, pkg.arch, tag
            );
            if !first_desc.is_empty() {
                println!("  {first_desc}");
            }
            count += 1;
            if count >= 60 {
                println!("... (showing first 60 matches; refine your search query)");
                break;
            }
        }
    }
    if count == 0 {
        println!("No packages matching '{q}'.");
    }
    Ok(())
}

fn cmd_show(env: &PkgEnv, names: &[String]) -> Result<(), String> {
    if names.is_empty() {
        return Err("Usage: pkg show <package>".to_string());
    }
    let idx = load_or_update_index(env)?;
    for raw in names {
        let Some(name) = idx.resolve_name(raw) else {
            return Err(format!("E: No package found matching '{raw}'"));
        };
        let pkg = &idx.packages[&name];
        println!("Package: {}", pkg.name);
        println!("Version: {}", pkg.version);
        println!("Architecture: {}", pkg.arch);
        if !pkg.depends_raw.is_empty() {
            println!("Depends: {}", pkg.depends_raw);
        }
        println!("Download-Size: {}", format_size(pkg.size));
        println!("Installed-Size: {} kB", pkg.installed_size_kb);
        println!("APT-Sources: termux-main stable/main");
        println!("Description: {}", pkg.description);
        println!();
    }
    Ok(())
}

fn cmd_list_installed(env: &PkgEnv) {
    let installed = load_installed(env);
    if installed.is_empty() {
        println!("No packages installed via pkg yet. Try: pkg install nano git python");
        return;
    }
    for rec in installed.values() {
        println!(
            "\x1b[1;32m{}\x1b[0m/stable,now {} {} [installed]",
            rec.name, rec.version, rec.arch
        );
    }
}

fn cmd_list_all(env: &PkgEnv) -> Result<(), String> {
    let idx = load_or_update_index(env)?;
    let installed = load_installed(env);
    for pkg in idx.packages.values() {
        let tag = if installed.contains_key(&pkg.name) {
            " [installed]"
        } else {
            ""
        };
        println!("{}/stable {} {}{}", pkg.name, pkg.version, pkg.arch, tag);
    }
    Ok(())
}

fn cmd_files(env: &PkgEnv, names: &[String]) -> Result<(), String> {
    if names.is_empty() {
        return Err("Usage: pkg files <package>".to_string());
    }
    let installed = load_installed(env);
    for name in names {
        let Some(rec) = installed.get(name) else {
            return Err(format!("Package '{name}' is not installed."));
        };
        for f in &rec.files {
            println!("{}/{f}", env.usr_dir.display());
        }
    }
    Ok(())
}

fn cmd_clean(env: &PkgEnv) -> Result<(), String> {
    let mut removed = 0usize;
    let mut freed = 0u64;
    if let Ok(entries) = fs::read_dir(&env.cache_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(meta) = fs::metadata(&path) {
                freed += meta.len();
            }
            if fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    println!(
        "Cleaned {removed} cached archive(s), freed {}.",
        format_size(freed)
    );
    Ok(())
}

fn print_help() {
    println!(
        "Usage: pkg command [arguments]\n\n\
         A Termux package manager client for Singularity (termux-main).\n\n\
         Commands:\n\
         \x20 update              Update package lists from Termux mirrors\n\
         \x20 upgrade             Upgrade installed packages\n\
         \x20 install <pkgs...>   Install one or more Termux packages (alias: i, add)\n\
         \x20 uninstall <pkgs...> Remove installed packages (alias: remove, rm)\n\
         \x20 reinstall <pkgs...> Reinstall specified packages\n\
         \x20 search <query>      Search packages by name or description\n\
         \x20 show <pkg>          Show detailed package metadata\n\
         \x20 list-installed      List packages installed via pkg\n\
         \x20 list-all            List all packages available in termux-main\n\
         \x20 files <pkg>         List files installed by a package\n\
         \x20 clean / autoclean   Clear downloaded .deb cache\n\n\
         Aliases: apt, apt-get, dpkg (-l, -L, -i)"
    );
}

fn run_cli() -> Result<(), String> {
    let raw_args: Vec<String> = env::args().collect();
    let invoked = raw_args
        .first()
        .and_then(|s| Path::new(s).file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("pkg");

    let mut yes_flag = false;
    let mut reinstall_flag = false;
    let mut positional: Vec<String> = Vec::new();
    for arg in raw_args.iter().skip(1) {
        match arg.as_str() {
            "-y" | "--yes" | "--assume-yes" => yes_flag = true,
            "--reinstall" => reinstall_flag = true,
            "-q" | "-qq" | "--no-install-recommends" => {}
            _ => positional.push(arg.clone()),
        }
    }

    if positional.is_empty() {
        print_help();
        return Ok(());
    }

    let env = PkgEnv::from_env()?;

    // Support basic `dpkg -l`, `dpkg -L <pkg>`, `dpkg -i <file.deb>`.
    if invoked == "dpkg" {
        match positional[0].as_str() {
            "-l" | "--list" => {
                cmd_list_installed(&env);
                return Ok(());
            }
            "-L" | "--listfiles" => return cmd_files(&env, &positional[1..]),
            "-i" | "--install" => {
                let Some(deb) = positional.get(1) else {
                    return Err("Usage: dpkg -i <file.deb>".to_string());
                };
                let deb_path = PathBuf::from(deb);
                let name = deb_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("local-pkg")
                    .split('_')
                    .next()
                    .unwrap_or("local-pkg")
                    .to_string();
                return install_single_deb(&env, &deb_path, &name, "local", &env.arch, 0, Vec::new());
            }
            _ => {}
        }
    }

    let sub = positional[0].as_str();
    let rest = &positional[1..];
    match sub {
        "update" | "upd" => {
            cmd_update(&env, false)?;
            Ok(())
        }
        "upgrade" | "upg" | "up" | "full-upgrade" | "dist-upgrade" => cmd_upgrade(&env, yes_flag),
        "install" | "i" | "in" | "add" => cmd_install(&env, rest, yes_flag, reinstall_flag),
        "reinstall" | "rei" => cmd_install(&env, rest, yes_flag, true),
        "uninstall" | "remove" | "rm" | "un" | "del" | "delete" | "purge" => {
            cmd_uninstall(&env, rest, yes_flag)
        }
        "search" | "se" | "s" => cmd_search(&env, rest),
        "show" | "sh" | "info" => cmd_show(&env, rest),
        "list-installed" | "li" => {
            cmd_list_installed(&env);
            Ok(())
        }
        "list-all" | "la" => cmd_list_all(&env),
        "list" => {
            if rest.iter().any(|r| r == "--installed") {
                cmd_list_installed(&env);
                Ok(())
            } else {
                cmd_list_all(&env)
            }
        }
        "files" | "f" => cmd_files(&env, rest),
        "clean" | "autoclean" | "cl" => cmd_clean(&env),
        "help" | "-h" | "--help" => {
            print_help();
            Ok(())
        }
        other => Err(format!(
            "E: Invalid operation '{other}'. Run 'pkg help' for available commands."
        )),
    }
}

fn main() -> ExitCode {
    match run_cli() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_packages_index_and_resolves_dependencies_transitively() {
        let sample = "\
Package: ncurses
Version: 6.5
Architecture: aarch64
Filename: pool/main/n/ncurses/ncurses_6.5_aarch64.deb
Size: 500000
Installed-Size: 1800
SHA256: aaaa
Description: Terminal handling library

Package: nano
Version: 9.3
Architecture: aarch64
Depends: ncurses (>= 6.4), libandroid-support | missing-alt
Filename: pool/main/n/nano/nano_9.3_aarch64.deb
Size: 210000
Installed-Size: 640
SHA256: bbbb
Provides: editor
Description: Small friendly text editor

Package: libandroid-support
Version: 29
Architecture: aarch64
Filename: pool/main/l/libandroid-support/libandroid-support_29_aarch64.deb
Size: 12000
Installed-Size: 40
SHA256: cccc
Description: Android support library
";
        let idx = RepoIndex::parse(sample);
        assert_eq!(idx.packages.len(), 3);
        assert_eq!(idx.resolve_name("editor").as_deref(), Some("nano"));

        let installed = BTreeMap::new();
        let plan = idx
            .resolve_install_plan(&["nano".to_string()], &installed, false)
            .unwrap();
        let names: Vec<&str> = plan.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names.len(), 3);
        assert!(names.contains(&"ncurses"));
        assert!(names.contains(&"libandroid-support"));
        assert_eq!(*names.last().unwrap(), "nano");
    }

    #[test]
    fn rewrites_termux_shebang_and_ignores_binary_elf() {
        let script = b"#!/data/data/com.termux/files/usr/bin/python3 -u\nprint('hi')\n";
        let out = rewrite_script_shebang(script, "/data/user/0/dev.singularity.app/files/prefix/usr", "/data/user/0/dev.singularity.app/files/prefix/bin")
            .expect("shebang should be rewritten");
        assert!(String::from_utf8(out)
            .unwrap()
            .starts_with("#!/data/user/0/dev.singularity.app/files/prefix/usr/bin/python3 -u\n"));

        let elf = b"\x7fELF\x02\x01\x01\x00";
        assert!(rewrite_script_shebang(elf, "/tmp/usr", "/tmp/bin").is_none());
    }

    #[test]
    fn extracts_data_tar_member_from_ar_deb() {
        let dir = env::temp_dir().join(format!("singularity-pkg-ar-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let deb = dir.join("test.deb");
        let payload = b"FAKE-XZ-TAR-DATA";
        let mut ar = Vec::new();
        ar.extend_from_slice(b"!<arch>\n");
        let make_hdr = |name: &str, size: usize| -> [u8; 60] {
            let s = format!("{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n", name, "0", "0", "0", "100644", size);
            let mut h = [0u8; 60];
            h.copy_from_slice(&s.as_bytes()[..60]);
            h
        };
        ar.extend_from_slice(&make_hdr("debian-binary", 4));
        ar.extend_from_slice(b"2.0\n");
        ar.extend_from_slice(&make_hdr("data.tar.xz", payload.len()));
        ar.extend_from_slice(payload);
        fs::write(&deb, &ar).unwrap();

        let (member, out_path) = extract_deb_data_member(&deb, &dir).unwrap();
        assert_eq!(member, "data.tar.xz");
        assert_eq!(fs::read(&out_path).unwrap(), payload);

        let _ = fs::remove_dir_all(&dir);
    }
}
