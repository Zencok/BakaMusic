//! Local & remote `.mftheme` theme pack manager (bakamusic-theme@2).

use crate::downloader::build_http_client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    io::{Cursor, Read},
    path::{Component, Path, PathBuf},
};

const MAX_THEME_ZIP_BYTES: usize = 32 * 1024 * 1024;
const MAX_THEME_FILE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeContents {
    pub raw_css: String,
    pub iframe_html: Option<String>,
}

fn sha256_short(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

fn ensure_root(root: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(root).map_err(|e| format!("failed to create themepacks dir: {e}"))?;
    Ok(root.to_path_buf())
}

fn read_pack_dir(dir: &Path) -> Option<Value> {
    let config_path = dir.join("config.json");
    let raw = std::fs::read_to_string(&config_path).ok()?;
    let mut json: Value = serde_json::from_str(&raw).ok()?;
    let obj = json.as_object_mut()?;
    let hash = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_owned();
    obj.insert("path".into(), Value::String(dir.to_string_lossy().into_owned()));
    obj.entry("hash".to_owned())
        .or_insert_with(|| Value::String(hash));
    Some(json)
}

pub fn load_theme_packs(root: &Path) -> Result<Vec<Value>, String> {
    let root = ensure_root(root)?;
    let mut packs = Vec::new();
    let entries = std::fs::read_dir(&root)
        .map_err(|e| format!("failed to read themepacks directory: {e}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(pack) = read_pack_dir(&path) {
                packs.push(pack);
            }
        }
    }
    Ok(packs)
}

fn assert_within_root(root: &Path, target: &Path) -> Result<PathBuf, String> {
    let canon_root = std::fs::canonicalize(root)
        .map_err(|e| format!("failed to resolve themepacks root: {e}"))?;
    let canon_target = std::fs::canonicalize(target)
        .map_err(|e| format!("theme pack path does not exist: {e}"))?;
    if !canon_target.starts_with(&canon_root) {
        return Err("Theme pack path is outside the managed themepacks directory".into());
    }
    Ok(canon_target)
}

pub fn read_theme_contents(root: &Path, theme_path: &str) -> Result<ThemeContents, String> {
    let root = ensure_root(root)?;
    let dir = assert_within_root(&root, Path::new(theme_path))?;
    let css_path = dir.join("index.css");
    let raw_css = std::fs::read_to_string(&css_path)
        .map_err(|e| format!("failed to read theme index.css: {e}"))?;
    let iframe_path = dir.join("iframe.html");
    let iframe_html = if iframe_path.is_file() {
        std::fs::read_to_string(&iframe_path).ok()
    } else {
        None
    };
    Ok(ThemeContents {
        raw_css,
        iframe_html,
    })
}

fn sanitize_zip_entry(name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => out.push(part),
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

pub fn install_theme_pack_bytes(root: &Path, bytes: &[u8]) -> Result<Value, String> {
    if bytes.is_empty() || bytes.len() > MAX_THEME_ZIP_BYTES {
        return Err("Theme pack archive is empty or exceeds 32 MiB".into());
    }
    let root = ensure_root(root)?;
    let hash = sha256_short(bytes);
    let target_dir = root.join(&hash);
    if target_dir.exists() {
        let _ = std::fs::remove_dir_all(&target_dir);
    }
    std::fs::create_dir_all(&target_dir)
        .map_err(|e| format!("failed to prepare theme dir: {e}"))?;

    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| format!("invalid theme zip archive: {e}"))?;

    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| format!("failed to read zip entry: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        if entry.size() > MAX_THEME_FILE_BYTES {
            let _ = std::fs::remove_dir_all(&target_dir);
            return Err("Theme pack entry exceeds 16 MiB".into());
        }
        let Some(rel) = sanitize_zip_entry(entry.name()) else {
            let _ = std::fs::remove_dir_all(&target_dir);
            return Err("Unsafe path inside theme archive".into());
        };
        let dest = target_dir.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create theme subdir: {e}"))?;
        }
        let mut buf = Vec::with_capacity(entry.size() as usize);
        entry
            .read_to_end(&mut buf)
            .map_err(|e| format!("failed to extract theme entry: {e}"))?;
        std::fs::write(&dest, buf).map_err(|e| format!("failed to write theme file: {e}"))?;
    }

    if !target_dir.join("config.json").is_file() || !target_dir.join("index.css").is_file() {
        let _ = std::fs::remove_dir_all(&target_dir);
        return Err("Theme pack missing config.json or index.css".into());
    }

    read_pack_dir(&target_dir).ok_or_else(|| {
        let _ = std::fs::remove_dir_all(&target_dir);
        "Theme pack config.json is invalid JSON".to_owned()
    })
}

pub fn install_theme_pack_local(root: &Path, archive_path: &str) -> Result<Value, String> {
    let bytes = std::fs::read(archive_path)
        .map_err(|e| format!("failed to read theme pack file: {e}"))?;
    install_theme_pack_bytes(root, &bytes)
}

pub async fn install_theme_pack_remote(
    root: PathBuf,
    proxy_url: Option<String>,
    remote_url: String,
) -> Result<Value, String> {
    let trimmed = remote_url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("Remote theme URL must use http:// or https://".into());
    }
    let client = build_http_client(proxy_url.as_deref())?;
    let resp = client
        .get(trimmed)
        .send()
        .await
        .map_err(|e| format!("failed to download theme pack: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("theme download HTTP {}", resp.status().as_u16()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("failed to read theme download body: {e}"))?;
    tokio::task::spawn_blocking(move || install_theme_pack_bytes(&root, &bytes))
        .await
        .map_err(|e| format!("theme extraction join error: {e}"))?
}

pub fn uninstall_theme_pack(root: &Path, theme_path: &str) -> Result<(), String> {
    let root = ensure_root(root)?;
    let dir = assert_within_root(&root, Path::new(theme_path))?;
    std::fs::remove_dir_all(&dir).map_err(|e| format!("failed to remove theme pack: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn installs_reads_and_uninstalls_valid_mftheme_archive() {
        let tmp = std::env::temp_dir().join(format!("baka-theme-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("config.json", opts).unwrap();
            zw.write_all(br#"{"spec":"bakamusic-theme@2","name":"Demo","scheme":"dark"}"#)
                .unwrap();
            zw.start_file("index.css", opts).unwrap();
            zw.write_all(b":root { --theme-primary: #ff9850; --theme-bg: #111; --theme-text: #fff; --theme-scheme: dark; }")
                .unwrap();
            zw.finish().unwrap();
        }

        let installed = install_theme_pack_bytes(&tmp, buf.get_ref()).unwrap();
        let pack_path = installed.get("path").and_then(Value::as_str).unwrap();
        let listed = load_theme_packs(&tmp).unwrap();
        assert_eq!(listed.len(), 1);

        let contents = read_theme_contents(&tmp, pack_path).unwrap();
        assert!(contents.raw_css.contains("--theme-primary"));
        assert!(contents.iframe_html.is_none());

        uninstall_theme_pack(&tmp, pack_path).unwrap();
        assert!(load_theme_packs(&tmp).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rejects_zip_slip_entries() {
        assert!(sanitize_zip_entry("../evil.css").is_none());
        assert!(sanitize_zip_entry("/etc/passwd").is_none());
        assert_eq!(
            sanitize_zip_entry("assets/bg.png"),
            Some(PathBuf::from("assets").join("bg.png"))
        );
    }
}
