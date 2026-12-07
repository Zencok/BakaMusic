//! Self-appended `.tar.zst` payload packer, reader, and streaming extractor.
//!
//! Layout of a packaged `BakaMusic-Setup.exe`:
//! `[clean baka-installer.exe stub][tar.zst payload][footer: 36 bytes]`
//!
//! Footer (little-endian):
//! - `payload_len: u64` (8 bytes)
//! - `uncompressed_bytes: u64` (8 bytes)
//! - `file_count: u32` (4 bytes)
//! - `magic: [u8; 16]` = `b"BAKASETUP_V1____"`

use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
};

pub const FOOTER_MAGIC: &[u8; 16] = b"BAKASETUP_V1____";
pub const FOOTER_SIZE: u64 = 36;

#[derive(Debug, Clone, Copy)]
pub struct PayloadFooter {
    pub stub_len: u64,
    pub payload_offset: u64,
    pub payload_len: u64,
    pub uncompressed_bytes: u64,
    pub file_count: u32,
}

fn dir_stats(dir: &Path) -> io::Result<(u64, u32)> {
    let mut total_bytes = 0u64;
    let mut count = 0u32;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            let (b, c) = dir_stats(&path)?;
            total_bytes = total_bytes.saturating_add(b);
            count = count.saturating_add(c);
        } else if path.is_file() {
            total_bytes = total_bytes.saturating_add(entry.metadata()?.len());
            count = count.saturating_add(1);
        }
    }
    Ok((total_bytes, count))
}

fn append_dir_to_tar<W: Write>(
    builder: &mut tar::Builder<W>,
    root: &Path,
    current: &Path,
) -> io::Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(current)?
        .filter_map(|e| e.ok().map(|v| v.path()))
        .collect();
    entries.sort();

    for path in entries {
        let rel = path
            .strip_prefix(root)
            .map_err(|e| io::Error::other(e.to_string()))?;
        if path.is_dir() {
            append_dir_to_tar(builder, root, &path)?;
        } else if path.is_file() {
            builder.append_path_with_name(&path, rel)?;
        }
    }
    Ok(())
}

/// Package `source_dir` into a single-file self-extracting installer at `output_exe`
/// using `stub_exe` as the executable prefix.
pub fn pack_installer(
    stub_exe: &Path,
    source_dir: &Path,
    output_exe: &Path,
    zstd_level: i32,
) -> Result<PayloadFooter, String> {
    if !stub_exe.is_file() {
        return Err(format!("Stub executable not found: {}", stub_exe.display()));
    }
    if !source_dir.is_dir() {
        return Err(format!(
            "Payload source directory not found: {}",
            source_dir.display()
        ));
    }

    let (uncompressed_bytes, file_count) =
        dir_stats(source_dir).map_err(|e| format!("failed to scan source dir: {e}"))?;
    if file_count == 0 {
        return Err("Source directory contains no files to pack".into());
    }

    if let Some(parent) = output_exe.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create output dir: {e}"))?;
    }

    // If stub_exe itself already had a payload, strip it so we always copy the clean stub.
    let clean_stub_len = match read_footer(stub_exe) {
        Ok(Some(f)) => f.stub_len,
        _ => fs::metadata(stub_exe)
            .map_err(|e| format!("failed to stat stub exe: {e}"))?
            .len(),
    };

    let mut out =
        File::create(output_exe).map_err(|e| format!("failed to create output exe: {e}"))?;
    {
        let stub_file =
            File::open(stub_exe).map_err(|e| format!("failed to open stub exe: {e}"))?;
        let mut limited = stub_file.take(clean_stub_len);
        io::copy(&mut limited, &mut out).map_err(|e| format!("failed to copy stub exe: {e}"))?;
    }

    let payload_offset = out
        .stream_position()
        .map_err(|e| format!("failed to query stream position: {e}"))?;

    {
        let mut encoder = zstd::stream::Encoder::new(&mut out, zstd_level)
            .map_err(|e| format!("failed to init zstd encoder: {e}"))?;
        let _ = encoder.multithread(
            std::thread::available_parallelism()
                .map(|n| n.get() as u32)
                .unwrap_or(4),
        );
        {
            let mut tar_builder = tar::Builder::new(&mut encoder);
            append_dir_to_tar(&mut tar_builder, source_dir, source_dir)
                .map_err(|e| format!("failed to write tar archive: {e}"))?;
            tar_builder
                .finish()
                .map_err(|e| format!("failed to finish tar archive: {e}"))?;
        }
        encoder
            .finish()
            .map_err(|e| format!("failed to finish zstd stream: {e}"))?;
    }

    let payload_end = out
        .stream_position()
        .map_err(|e| format!("failed to query end position: {e}"))?;
    let payload_len = payload_end.saturating_sub(payload_offset);

    out.write_all(&payload_len.to_le_bytes())
        .map_err(|e| e.to_string())?;
    out.write_all(&uncompressed_bytes.to_le_bytes())
        .map_err(|e| e.to_string())?;
    out.write_all(&file_count.to_le_bytes())
        .map_err(|e| e.to_string())?;
    out.write_all(FOOTER_MAGIC).map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;

    Ok(PayloadFooter {
        stub_len: clean_stub_len,
        payload_offset,
        payload_len,
        uncompressed_bytes,
        file_count,
    })
}

pub fn read_footer(exe_path: &Path) -> Result<Option<PayloadFooter>, String> {
    let mut file = File::open(exe_path).map_err(|e| format!("failed to open executable: {e}"))?;
    let total_len = file
        .metadata()
        .map_err(|e| format!("failed to stat executable: {e}"))?
        .len();
    if total_len < FOOTER_SIZE {
        return Ok(None);
    }

    file.seek(SeekFrom::End(-(FOOTER_SIZE as i64)))
        .map_err(|e| e.to_string())?;
    let mut buf = [0u8; FOOTER_SIZE as usize];
    file.read_exact(&mut buf).map_err(|e| e.to_string())?;

    if &buf[20..36] != FOOTER_MAGIC {
        return Ok(None);
    }

    let payload_len = u64::from_le_bytes(buf[0..8].try_into().unwrap());
    let uncompressed_bytes = u64::from_le_bytes(buf[8..16].try_into().unwrap());
    let file_count = u32::from_le_bytes(buf[16..20].try_into().unwrap());

    if payload_len + FOOTER_SIZE > total_len {
        return Err("Corrupted installer payload footer".into());
    }
    let payload_offset = total_len - FOOTER_SIZE - payload_len;

    Ok(Some(PayloadFooter {
        stub_len: payload_offset,
        payload_offset,
        payload_len,
        uncompressed_bytes,
        file_count,
    }))
}

fn sanitize_rel_path(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Extract embedded payload into `target_dir`, calling `on_progress(extracted_bytes, total_bytes, extracted_files, total_files, current_file)`.
pub fn extract_payload<F>(
    exe_path: &Path,
    footer: &PayloadFooter,
    target_dir: &Path,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u64, u64, u32, u32, &str),
{
    fs::create_dir_all(target_dir).map_err(|e| format!("failed to create install dir: {e}"))?;

    let mut file = File::open(exe_path).map_err(|e| format!("failed to open installer: {e}"))?;
    file.seek(SeekFrom::Start(footer.payload_offset))
        .map_err(|e| format!("failed to seek payload: {e}"))?;
    let bounded = file.take(footer.payload_len);
    let decoder =
        zstd::stream::Decoder::new(bounded).map_err(|e| format!("failed to init zstd decoder: {e}"))?;
    let mut archive = tar::Archive::new(decoder);

    let mut extracted_bytes = 0u64;
    let mut extracted_files = 0u32;

    let entries = archive
        .entries()
        .map_err(|e| format!("failed to read tar entries: {e}"))?;
    for entry_res in entries {
        let mut entry = entry_res.map_err(|e| format!("corrupted archive entry: {e}"))?;
        let raw_path = entry
            .path()
            .map_err(|e| format!("invalid archive path: {e}"))?
            .into_owned();
        let Some(rel) = sanitize_rel_path(&raw_path) else {
            return Err(format!("Unsafe archive path rejected: {}", raw_path.display()));
        };
        let dest = target_dir.join(&rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
        }
        let size = entry.size();
        let label = rel.to_string_lossy().into_owned();
        entry
            .unpack(&dest)
            .map_err(|e| format!("failed to unpack {}: {e}", dest.display()))?;

        extracted_bytes = extracted_bytes.saturating_add(size);
        extracted_files = extracted_files.saturating_add(1);
        on_progress(
            extracted_bytes,
            footer.uncompressed_bytes,
            extracted_files,
            footer.file_count,
            &label,
        );
    }

    Ok(())
}

/// Write only the clean executable stub (without the trailing payload) as `<install_dir>/uninstall.exe`.
pub fn write_clean_uninstaller(
    exe_path: &Path,
    footer: &PayloadFooter,
    dest_path: &Path,
) -> Result<(), String> {
    let src = File::open(exe_path).map_err(|e| format!("failed to open installer exe: {e}"))?;
    let mut dst =
        File::create(dest_path).map_err(|e| format!("failed to create uninstall.exe: {e}"))?;
    let mut limited = src.take(footer.stub_len);
    io::copy(&mut limited, &mut dst).map_err(|e| format!("failed to write uninstall.exe: {e}"))?;
    dst.flush().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_extracts_and_writes_clean_uninstaller_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("baka-inst-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let src = tmp.join("src");
        let out_dir = tmp.join("installed");
        fs::create_dir_all(src.join("resources")).unwrap();
        fs::write(src.join("baka-music-desktop.exe"), b"FAKE_EXE_BYTES_1234567890").unwrap();
        fs::write(src.join("resources/hello.txt"), b"hello modern installer").unwrap();

        let stub = tmp.join("stub.exe");
        fs::write(&stub, b"STUB_HEADER_BYTES").unwrap();

        let packaged = tmp.join("BakaMusic-Setup.exe");
        let packed_footer = pack_installer(&stub, &src, &packaged, 3).unwrap();
        assert_eq!(packed_footer.file_count, 2);

        let detected = read_footer(&packaged).unwrap().expect("footer must exist");
        assert_eq!(detected.stub_len, b"STUB_HEADER_BYTES".len() as u64);
        assert_eq!(detected.file_count, 2);

        let mut progress_calls = 0usize;
        extract_payload(&packaged, &detected, &out_dir, |_, _, _, _, _| {
            progress_calls += 1;
        })
        .unwrap();
        assert_eq!(progress_calls, 2);
        assert_eq!(
            fs::read(out_dir.join("resources/hello.txt")).unwrap(),
            b"hello modern installer"
        );

        let uninst = out_dir.join("uninstall.exe");
        write_clean_uninstaller(&packaged, &detected, &uninst).unwrap();
        assert_eq!(fs::read(&uninst).unwrap(), b"STUB_HEADER_BYTES");
        assert!(read_footer(&uninst).unwrap().is_none());

        let _ = fs::remove_dir_all(&tmp);
    }
}
