//! Unpacking a download (registry.go's extractArchive and its helpers): a
//! .zip, .tar.gz or .tar.bz2, or a bare executable, each entry kept inside
//! the target folder, without links, and within the size and count limits.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use super::{Format, MAX_EXTRACTED_BYTES, MAX_EXTRACTED_FILES, archive_format, path_base};

/// `extractArchive`: the download at archive (url_path: its URL's path)
/// unpacked into dst. One whose URL names no archive format and whose first
/// bytes are no archive Aide knows is a bare executable, placed as cmd.
pub(crate) fn extract_archive(archive: &Path, url_path: &str, cmd: &str, dst: &Path) -> Result<(), String> {
    match archive_format(url_path) {
        Format::Zip => return extract_zip(archive, dst),
        Format::TarGz => return extract_tar(archive, dst, gunzip),
        Format::TarBz2 => return extract_tar(archive, dst, bunzip2),
        Format::Unsupported => return Err(format!("unsupported archive format for {:?}", path_base(url_path))),
        Format::Sniff => {}
    }
    let mut hdr = Vec::with_capacity(6);
    File::open(archive).map_err(|e| e.to_string())?.take(6).read_to_end(&mut hdr).map_err(|e| e.to_string())?;
    if hdr.starts_with(b"PK\x03\x04") {
        return extract_zip(archive, dst);
    }
    if hdr.starts_with(&[0x1f, 0x8b]) {
        return extract_tar(archive, dst, gunzip);
    }
    if hdr.starts_with(b"BZh") {
        return extract_tar(archive, dst, bunzip2);
    }
    if hdr.starts_with(&[0xfd, b'7', b'z', b'X', b'Z', 0])
        || hdr.starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
        || hdr.starts_with(b"7z\xbc\xaf")
    {
        return Err(format!("unsupported archive format for {:?} (xz, zstd or 7z)", path_base(url_path)));
    }
    place_executable(archive, cmd, dst)
}

/// `placeExecutable`: a bare executable put where cmd names it.
fn place_executable(file: &Path, cmd: &str, dst: &Path) -> Result<(), String> {
    let target = safe_extract_path(dst, cmd.trim())?;
    if target == dst {
        return Err("registry binary target has empty cmd".into());
    }
    if let Some(p) = target.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let mut input = File::open(file).map_err(|e| e.to_string())?;
    let mut out = create(&target, 0o755)?;
    std::io::copy(&mut input, &mut out).map_err(|e| e.to_string())?;
    Ok(())
}

fn gunzip(f: File) -> Result<Box<dyn Read>, String> {
    Ok(Box::new(flate2::read::MultiGzDecoder::new(f)))
}

fn bunzip2(f: File) -> Result<Box<dyn Read>, String> {
    Ok(Box::new(bzip2_rs::DecoderReader::new(std::io::BufReader::new(f))))
}

/// `safeExtractPath`: where an entry goes under root, refused when it
/// would go anywhere else.
pub(crate) fn safe_extract_path(root: &Path, entry: &str) -> Result<PathBuf, String> {
    let slashed = if cfg!(windows) { entry.replace('/', "\\") } else { entry.to_string() };
    let cleaned = aide_base::paths::clean(&slashed);
    if cleaned == "." || cleaned.is_empty() {
        return Ok(root.to_path_buf());
    }
    let sep = std::path::MAIN_SEPARATOR;
    let escapes = || format!("archive entry {entry:?} escapes target directory");
    if Path::new(&cleaned).is_absolute()
        || cleaned.starts_with(sep)
        || cleaned.starts_with("..")
        || cleaned.contains(&format!("..{sep}"))
    {
        return Err(escapes());
    }
    #[cfg(windows)]
    if cleaned.as_bytes().get(1) == Some(&b':') {
        return Err(escapes());
    }
    Ok(root.join(cleaned))
}

fn create(target: &Path, mode: u32) -> Result<File, String> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, mode);
    #[cfg(not(unix))]
    let _ = mode;
    o.open(target).map_err(|e| e.to_string())
}

/// Copies at most what is left of the limit, and one byte more.
fn copy_limited(r: &mut dyn Read, out: &mut File, total: &mut u64) -> Result<(), String> {
    let mut lim = r.take(MAX_EXTRACTED_BYTES - *total + 1);
    let n = std::io::copy(&mut lim, out).map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    *total += n;
    if *total > MAX_EXTRACTED_BYTES {
        return Err(format!("extracted content exceeds {MAX_EXTRACTED_BYTES} byte limit"));
    }
    Ok(())
}

/// Entry by entry, each checked as Go checks it (never `ZipArchive::extract`,
/// which would make the links Go refuses): no symlinks, no entry outside
/// dst, and only the permission bits (no setuid, setgid or sticky).
fn extract_zip(archive: &Path, dst: &Path) -> Result<(), String> {
    let f = File::open(archive).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| format!("zip: {e}"))?;
    if z.len() > MAX_EXTRACTED_FILES {
        return Err(format!("archive contains too many entries ({})", z.len()));
    }
    let mut total = 0u64;
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|e| format!("zip: {e}"))?;
        // Go's Name is the stored bytes.
        let name = match f.name() {
            Ok(n) => n.into_owned(),
            Err(_) => String::from_utf8_lossy(f.name_raw()).into_owned(),
        };
        let mode = f.unix_mode().unwrap_or(0);
        if mode & 0o170000 == 0o120000 || f.is_symlink() {
            return Err(format!("archive contains disallowed symlink {name:?}"));
        }
        let target = safe_extract_path(dst, &name)?;
        if f.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let mut perm = mode & 0o777;
        if perm == 0 {
            perm = 0o644;
        }
        let mut out = create(&target, perm)?;
        copy_limited(&mut f, &mut out, &mut total)?;
    }
    Ok(())
}

fn extract_tar(
    archive: &Path,
    dst: &Path,
    decompress: fn(File) -> Result<Box<dyn Read>, String>,
) -> Result<(), String> {
    let f = File::open(archive).map_err(|e| e.to_string())?;
    let mut t = tar::Archive::new(decompress(f)?);
    let mut total = 0u64;
    let mut count = 0usize;
    for e in t.entries().map_err(|e| e.to_string())? {
        let mut e = e.map_err(|e| e.to_string())?;
        count += 1;
        if count > MAX_EXTRACTED_FILES {
            return Err(format!("archive contains too many entries (>{MAX_EXTRACTED_FILES})"));
        }
        let name = String::from_utf8_lossy(&e.path_bytes()).into_owned();
        let target = safe_extract_path(dst, &name)?;
        let kind = e.header().entry_type();
        if kind.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        } else if kind.is_file() {
            if let Some(p) = target.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            let mut perm = e.header().mode().unwrap_or(0) & 0o777;
            if perm == 0 {
                perm = 0o644;
            }
            let mut out = create(&target, perm)?;
            copy_limited(&mut e, &mut out, &mut total)?;
        } else if kind.is_symlink() || kind.is_hard_link() {
            return Err(format!("archive contains disallowed link {name:?}"));
        }
    }
    Ok(())
}

/// `moveDir`: a rename, or across devices a copy.
pub(crate) fn move_dir(src: &Path, dst: &Path) -> Result<(), String> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_tree(src, dst).map_err(|e| e.to_string())
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(src)?;
    if meta.is_dir() {
        std::fs::create_dir_all(dst)?;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            copy_tree(&e.path(), &dst.join(e.file_name()))?;
        }
        return Ok(());
    }
    let mut input = File::open(src)?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        o.mode(meta.permissions().mode() & 0o777);
    }
    let mut out = o.open(dst)?;
    std::io::copy(&mut input, &mut out)?;
    Ok(())
}
