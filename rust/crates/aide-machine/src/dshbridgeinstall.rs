//! `bridge_install.go` and `bridge_prepare.go` (Go's dshnative), with
//! apps/dsh-bridge's `embed.go`: the bridge plugin's package, carried in
//! aided and written out as an npm tarball for DSH's plugin manager to
//! install; the install handed to DSH itself (工单 #59) and its report.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::dshbridge::{bridge_dir, rendezvous_file};

/// The plugin's files (apps/dsh-bridge: package.json, cordis.patch.yml,
/// README.md, lib/*.js), by name, in the order of their names.
const FILES: &[(&str, &[u8])] = &[
    ("README.md", include_bytes!("../../../../apps/dsh-bridge/README.md")),
    ("cordis.patch.yml", include_bytes!("../../../../apps/dsh-bridge/cordis.patch.yml")),
    ("lib/host.js", include_bytes!("../../../../apps/dsh-bridge/lib/host.js")),
    ("lib/index.js", include_bytes!("../../../../apps/dsh-bridge/lib/index.js")),
    ("lib/native.js", include_bytes!("../../../../apps/dsh-bridge/lib/native.js")),
    ("lib/outbox.js", include_bytes!("../../../../apps/dsh-bridge/lib/outbox.js")),
    ("lib/server.js", include_bytes!("../../../../apps/dsh-bridge/lib/server.js")),
    ("package.json", include_bytes!("../../../../apps/dsh-bridge/package.json")),
];

/// `dshbridge.Version` / `ShippedVersion`: the plugin's version this build
/// ships (and prepares), from its package.json.
pub fn shipped_version() -> String {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct P {
        version: String,
    }
    let pkg = FILES.iter().find(|(n, _)| *n == "package.json").map_or(&[][..], |(_, b)| b);
    serde_json::from_slice::<P>(pkg).unwrap_or_default().version
}

/// A ustar header for a regular file (Go's tar.Writer for these small
/// files).
fn tar_header(name: &str, size: usize, mtime: u64) -> [u8; 512] {
    let mut h = [0u8; 512];
    let put = |h: &mut [u8; 512], at: usize, b: &[u8]| h[at..at + b.len()].copy_from_slice(b);
    put(&mut h, 0, name.as_bytes());
    put(&mut h, 100, b"0000644\0");
    put(&mut h, 108, b"0000000\0");
    put(&mut h, 116, b"0000000\0");
    put(&mut h, 124, format!("{size:011o}\0").as_bytes());
    put(&mut h, 136, format!("{mtime:011o}\0").as_bytes());
    put(&mut h, 148, b"        ");
    h[156] = b'0';
    put(&mut h, 257, b"ustar\0");
    put(&mut h, 263, b"00");
    let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
    put(&mut h, 148, format!("{sum:06o}\0 ").as_bytes());
    h
}

/// `dshbridge.Tarball`: the plugin as npm packs it: its files under
/// package/, the same bytes each time.
pub fn tarball() -> std::io::Result<Vec<u8>> {
    const WHEN: u64 = 499_162_500; // 1985-10-26T08:15:00Z, npm's fixed time
    let mut tar = Vec::new();
    for (name, b) in FILES {
        tar.extend(tar_header(&format!("package/{name}"), b.len(), WHEN));
        tar.extend(*b);
        tar.resize(tar.len().div_ceil(512) * 512, 0);
    }
    tar.extend([0u8; 1024]);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&tar)?;
    gz.finish()
}

/// `InstallRecord`: the install aided last handed to DSH: the session
/// doing it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct InstallRecord {
    pub session_id: String,
    pub package: String,
    /// Go's time.Time, as its JSON has it.
    pub started_at: String,
}

/// `InstallReport`: what DSH reported (`aided dsh-bridge report`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct InstallReport {
    pub ok: bool,
    /// Why it failed, or what is left to do, in words for the owner.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    pub at: String,
}

pub(crate) fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> std::io::Result<T> {
    let b = std::fs::read(path)?;
    serde_json::from_slice(&b).map_err(std::io::Error::other)
}

/// `writeJSON`: indented, by way of a file beside it.
fn write_json<T: Serialize>(path: &Path, v: &T) -> std::io::Result<()> {
    let b = serde_json::to_vec_pretty(v).map_err(std::io::Error::other)?;
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    write_private(&tmp, &b)?;
    std::fs::rename(&tmp, path)
}

fn write_private(path: &Path, b: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, b)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn mkdir_private(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// `BridgeInstalled`: whether DSH Desktop's profile has the plugin: its
/// package.json names it, or, where that can't be read, it has run there.
pub fn bridge_installed(home: &str) -> bool {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct P {
        dependencies: Option<std::collections::HashMap<String, String>>,
    }
    match read_json::<P>(&Path::new(home).join("profiles").join("desktop").join("package.json")) {
        Ok(p) => p.dependencies.and_then(|d| d.get("@aide/dsh-bridge").cloned()).is_some_and(|v| !v.is_empty()),
        Err(_) => std::fs::metadata(rendezvous_file(home)).is_ok(),
    }
}

fn install_file(home: &str) -> PathBuf {
    PathBuf::from(bridge_dir(home)).join("install.json")
}

/// `ReportFile`: where `aided dsh-bridge report` leaves DSH's report.
pub fn report_file(home: &str) -> PathBuf {
    PathBuf::from(bridge_dir(home)).join("install-report.json")
}

/// `StartInstall`: records a new install handed to DSH, forgetting the
/// last report.
pub fn start_install(home: &str, r: &InstallRecord) -> std::io::Result<()> {
    mkdir_private(Path::new(&bridge_dir(home)))?;
    match std::fs::remove_file(report_file(home)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    write_json(&install_file(home), r)
}

/// `LastInstall`: the install last handed to DSH, and its report if DSH
/// made one since.
pub fn last_install(home: &str) -> (Option<InstallRecord>, Option<InstallReport>) {
    let rec = match read_json::<InstallRecord>(&install_file(home)) {
        Ok(r) if !r.session_id.is_empty() => r,
        _ => return (None, None),
    };
    let started = crate::parse_go_time(&rec.started_at);
    match read_json::<InstallReport>(&report_file(home)) {
        Ok(rep) if crate::parse_go_time(&rep.at) >= started => (Some(rec), Some(rep)),
        _ => (Some(rec), None),
    }
}

/// `Report`: writes DSH's report for aided to read.
pub fn report(home: &str, ok: bool, reason: &str, now: SystemTime) -> Result<(), String> {
    let reason = reason.trim();
    if !ok && reason.is_empty() {
        return Err("say why it failed (--reason): the owner reads it on the Connect page".into());
    }
    mkdir_private(Path::new(&bridge_dir(home))).map_err(|e| e.to_string())?;
    write_json(&report_file(home), &InstallReport { ok, reason: reason.into(), at: crate::go_time_json(now) })
        .map_err(|e| e.to_string())
}

/// `ReportStamp`: changes when a report is written: aided checks the
/// plugin again then.
pub fn report_stamp(home: &str) -> Option<SystemTime> {
    std::fs::metadata(report_file(home)).and_then(|m| m.modified()).ok()
}

/// `PreparedPackage`: the plugin's package PrepareBridge wrote in home, of
/// the version this build ships; "" when there is none.
pub fn prepared_package(home: &str) -> String {
    let p = PathBuf::from(bridge_dir(home)).join(format!("aide-dsh-bridge-{}.tgz", shipped_version()));
    match std::fs::metadata(&p) {
        Ok(m) if m.is_file() && m.len() > 0 => p.to_string_lossy().into_owned(),
        _ => String::new(),
    }
}

/// `Prepared`: what PrepareBridge did.
#[derive(Clone, Debug, Default)]
pub struct Prepared {
    /// The plugin's npm tarball, to install from.
    pub package: String,
    pub version: String,
    /// The folder the configuration was copied to; backed_up, the files
    /// copied, relative to the DSH home.
    pub backup: String,
    pub backed_up: Vec<String>,
    /// DSH Desktop's profile was found at <home>/profiles/desktop.
    pub desktop_profile: bool,
}

fn is_config(name: &str) -> bool {
    [".json", ".yml", ".yaml"].iter().any(|e| name.ends_with(e))
}

/// `PrepareBridge`: backs up the DSH home's configuration (its own and
/// each profile's package.json, cordis.patch.yml, lock and compatibility
/// files: not sessions, not installed packages) into
/// bridge_dir(home)/backups/<time>, and writes the plugin's package into
/// bridge_dir(home). It changes nothing DSH reads.
pub fn prepare_bridge(home: &str, now: SystemTime) -> Result<Prepared, String> {
    if !std::fs::metadata(home).is_ok_and(|m| m.is_dir()) {
        return Err(format!("no DSH home at {home}: open DSH Desktop once first"));
    }
    let dir = PathBuf::from(bridge_dir(home));
    let stamp = jiff::Timestamp::try_from(now).map(|t| t.strftime("%Y%m%d-%H%M%S").to_string()).unwrap_or_default();
    let backup = dir.join("backups").join(stamp);
    mkdir_private(&backup).map_err(|e| e.to_string())?;
    let mut p =
        Prepared { backup: backup.to_string_lossy().into_owned(), version: shipped_version(), ..Default::default() };
    let copy_config = |rel: &Path, p: &mut Prepared| -> std::io::Result<()> {
        let Ok(rd) = std::fs::read_dir(Path::new(home).join(rel)) else { return Ok(()) };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !e.file_type().is_ok_and(|t| t.is_file()) || !is_config(&name) {
                continue;
            }
            let b = std::fs::read(e.path())?;
            let to = backup.join(rel).join(&name);
            mkdir_private(to.parent().unwrap_or(&backup))?;
            write_private(&to, &b)?;
            p.backed_up.push(aide_base::paths::clean(&rel.join(&name).to_string_lossy()));
        }
        Ok(())
    };
    copy_config(Path::new("."), &mut p).map_err(|e| e.to_string())?;
    if let Ok(rd) = std::fs::read_dir(Path::new(home).join("profiles")) {
        for pr in rd.flatten() {
            if !pr.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = pr.file_name().to_string_lossy().into_owned();
            if name == "desktop" {
                p.desktop_profile = true;
            }
            copy_config(&Path::new("profiles").join(&name), &mut p).map_err(|e| e.to_string())?;
        }
    }
    p.backed_up.sort();
    let tgz = tarball().map_err(|e| e.to_string())?;
    let pkg = dir.join(format!("aide-dsh-bridge-{}.tgz", p.version));
    let tmp = PathBuf::from(format!("{}.tmp", pkg.display()));
    std::fs::write(&tmp, tgz).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &pkg).map_err(|e| e.to_string())?;
    p.package = pkg.to_string_lossy().into_owned();
    Ok(p)
}

/// `InstallPrompt`: DSH's task: install the plugin's package in DSH
/// Desktop's profile and say how it went (工单 #59).
pub fn install_prompt(home: &str, pkg: &str, version: &str, aided: &str) -> String {
    let profile = aide_base::paths::join(&[home, "profiles", "desktop"]);
    // Quoted as a shell takes it (not Go's %q, which would double a Windows path's backslashes).
    let aided = format!("\"{aided}\"");
    let report = format!("{aided} dsh-bridge report");
    let bridge = bridge_dir(home);
    format!(
        r#"请把 Aide 桥接插件装进 DSH Desktop，装好后让它生效，并把结果回报给 Aide。所有者只点了一次「安装」，不会再动手：不要让所有者去插件页操作或碰文件路径。

- 插件包：{pkg}（@aide/dsh-bridge {version}）
- DSH Desktop 的 profile：{profile}
- Aide 已把 DSH 的配置文件备份在 {bridge}/backups/ 下最新的目录里。

步骤：

1. 用 DSH 自己的插件管理把这个包装进 DSH Desktop 的 desktop profile（已装旧版就升级）。不要手工往 node_modules 里拷文件，也不要改别的插件。

2. 装不上时先找真因，不要只看「没有写入权限」这句话：
   - 读插件管理这次操作的 pnpm 日志（profile 下 .plugin-manager/logs/ 里最新那次操作的 pnpm.log）最后几行，看真正的报错。
   - EPERM / EBUSY 且是 rename 或 unlink 某个包的目录时，多半不是权限：是有程序正在运行那个包里的可执行文件，系统不让替换（Windows 尤其如此）。找出可执行文件路径落在这个 profile 的 node_modules 下、正在运行的进程（Windows 可用 Get-CimInstance Win32_Process 看 ExecutablePath），弄清它属于哪个插件（常见是别的插件的常驻连接器）。先退出 DSH Desktop 再装；若这类进程在 DSH Desktop 退出后仍在跑，只结束这些进程（它们随 DSH Desktop 重启会再起来），不要动别的进程。
   - 真是目录权限问题时（Get-Acl / ls -l 能看出当前用户没有写权限），说明是哪个目录、属主是谁。
   - 用户目录不匹配：确认 DSH Desktop 实际用的 DSH home 就是 {home}（不是另一个用户或另一个 DSH_HOME），不是就说出实际用的是哪个。

3. 检查 profile 有没有被上一次失败的安装弄坏：node_modules 里有没有包缺了 package.json、只剩一半文件。有就用插件管理的修复 / 按 lockfile 重装把它修好（锁解开以后再修）。

4. 让插件生效：重启 DSH Desktop（退出后再打开）。重启后运行 {aided} dsh-bridge status，看到「plugin runs」才算装好。

5. 最后必须回报，二选一：
   - 装好且 status 显示 plugin runs：{report} --ok
   - 装好了但还没生效（比如没能重启 DSH Desktop）：{report} --ok --reason "<还差什么，一句话>"
   - 没装上：{report} --failed --reason "<真因，用所有者看得懂的中文一句话说清：是什么、在哪、为什么>"
   reason 会原样显示在 Aide 的连接页上，不要写成「失败」「权限不足」这种空话。

全程只动 DSH Desktop 的插件与它的 profile；需要结束进程、改权限时，在最后的回报里写明做了什么。"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TestTarball (apps/dsh-bridge): the same bytes twice, its files under
    /// package/, and a version.
    #[test]
    fn tarball_as_npm_packs_it() {
        let (a, b) = (tarball().unwrap(), tarball().unwrap());
        assert_eq!(a, b, "not the same bytes twice");
        let mut tar = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&a[..]), &mut tar).unwrap();
        let mut names = Vec::new();
        let mut at = 0;
        while at + 512 <= tar.len() && tar[at] != 0 {
            let h = &tar[at..at + 512];
            let name = String::from_utf8_lossy(&h[..100]).trim_end_matches('\0').to_string();
            let size = usize::from_str_radix(String::from_utf8_lossy(&h[124..135]).trim(), 8).unwrap();
            let sum: u32 =
                h.iter().enumerate().map(|(i, &b)| if (148..156).contains(&i) { 32 } else { u32::from(b) }).sum();
            let want = u32::from_str_radix(String::from_utf8_lossy(&h[148..154]).trim(), 8).unwrap();
            assert_eq!(sum, want, "{name}: checksum");
            names.push(name);
            at += 512 + size.div_ceil(512) * 512;
        }
        for want in [
            "package/package.json",
            "package/cordis.patch.yml",
            "package/README.md",
            "package/lib/index.js",
            "package/lib/server.js",
            "package/lib/host.js",
        ] {
            assert!(names.iter().any(|n| n == want), "no {want} in {names:?}");
        }
        assert!(!shipped_version().is_empty(), "no version");
    }

    /// TestPrepareBridge's say: the configuration backed up, the package
    /// written where PreparedPackage finds it; no home, refused.
    #[test]
    fn prepare_bridge_backs_up_and_writes() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().to_str().unwrap();
        assert!(prepare_bridge(&format!("{home}/none"), SystemTime::now()).is_err());
        std::fs::write(d.path().join("config.json"), "{}").unwrap();
        std::fs::create_dir_all(d.path().join("profiles").join("desktop")).unwrap();
        std::fs::write(d.path().join("profiles").join("desktop").join("package.json"), "{}").unwrap();
        std::fs::write(d.path().join("profiles").join("desktop").join("x.log"), "").unwrap();
        assert_eq!(prepared_package(home), "");
        let p = prepare_bridge(home, SystemTime::now()).unwrap();
        assert!(p.desktop_profile);
        assert_eq!(p.backed_up, ["config.json", "profiles/desktop/package.json"]);
        assert_eq!(prepared_package(home), p.package);
        assert!(!bridge_installed(home), "named in no profile");
    }

    /// TestInstallReport: a report older than the install is none; a
    /// failure must say why.
    #[test]
    fn install_and_report() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().to_str().unwrap();
        assert!(last_install(home).0.is_none());
        let t0 = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        report(home, true, "", t0).unwrap();
        let rec = InstallRecord { session_id: "s_1".into(), package: "p".into(), started_at: crate::go_time_json(t0) };
        start_install(home, &rec).unwrap();
        let (r, rep) = last_install(home);
        assert!(r.is_some() && rep.is_none(), "the report went with a new install");
        assert!(report(home, false, " ", t0).is_err());
        report(home, false, "no room", t0 + std::time::Duration::from_secs(1)).unwrap();
        let rep = last_install(home).1.unwrap();
        assert!(!rep.ok && rep.reason == "no room");
        assert!(report_stamp(home).is_some());
    }
}
