//! Self-update: check GitHub Releases for a newer `pac` and offer to install it.

use std::fs;
use std::io::IsTerminal;
use std::process::Command;

use crate::downloader;

const API: &str = "https://api.github.com/repos/xdevlinuxuser/pac/releases/latest";

pub struct Asset {
    pub name: String,
    pub url: String,
}

pub struct Release {
    pub tag: String,
    pub assets: Vec<Asset>,
}

pub fn latest_release() -> Result<Release, String> {
    let tmp = std::env::temp_dir().join("pac-update.json");
    let tmp_str = tmp.to_string_lossy().into_owned();
    downloader::download(API, &tmp_str).map_err(|e| format!("release check failed: {e}"))?;
    let text = fs::read_to_string(&tmp).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&tmp);
    let tag = json_field(&text, "tag_name");
    if tag.is_empty() {
        return Err("could not parse latest release".into());
    }
    let mut assets = Vec::new();
    // Extract each asset object and its name/browser_download_url.
    for obj in json_objects(&text) {
        if !obj.contains("\"browser_download_url\"") {
            continue;
        }
        let name = json_field(&obj, "name");
        let url = json_field(&obj, "browser_download_url");
        if !name.is_empty() && !url.is_empty() {
            assets.push(Asset { name, url });
        }
    }
    Ok(Release { tag, assets })
}

pub fn current_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

pub fn strip_v(tag: &str) -> String {
    tag.trim_start_matches('v').to_string()
}

pub fn needs_update(current: &str, latest: &str) -> bool {
    fn parts(v: &str) -> Vec<u64> {
        v.split('.').filter_map(|p| p.parse().ok()).collect()
    }
    let a = parts(current);
    let b = parts(latest);
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return y > x;
        }
    }
    false
}

/// Offer to install the latest release. Returns true if an update was applied.
pub fn self_update(assume_yes: bool) -> Result<bool, String> {
    let release = latest_release()?;
    let current = current_version();
    let latest_plain = strip_v(&release.tag);
    if !needs_update(&current, &latest_plain) {
        println!("[pac] already up to date ({current}).");
        return Ok(false);
    }
    println!("[pac] new version available: {current} -> {latest_plain}");
    let interactive = std::io::stdout().is_terminal();
    if !interactive && !assume_yes {
        println!("[pac] run `pac self-update --yes` to update.");
        return Ok(false);
    }
    let answer = if assume_yes {
        true
    } else {
        println!("Update pac to {latest_plain}? [Y/n] ");
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        line.trim().is_empty() || line.trim().eq_ignore_ascii_case("y")
    };
    if !answer {
        println!("[pac] skipping update.");
        return Ok(false);
    }
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == "pac-linux-x86_64")
        .or_else(|| {
            release
                .assets
                .iter()
                .find(|a| a.name.starts_with("pac-linux"))
        })
        .ok_or("no Linux binary asset found in release")?;
    let tmp = std::env::temp_dir().join("pac-new-binary");
    let tmp_str = tmp.to_string_lossy().into_owned();
    downloader::download(&asset.url, &tmp_str).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let backup = exe.with_extension("bak");
    fs::copy(&exe, &backup).map_err(|e| format!("cannot back up current binary: {e}"))?;

    // Try replacing without elevation first; fall back to sudo/doas if the
    // install location requires root.
    let copy_result = fs::copy(&tmp, &exe);
    if copy_result.is_err() {
        let elev = crate::runner::find_elevator().ok();
        if let Some(elev) = elev {
            let status = Command::new(&elev)
                .arg("cp")
                .arg(&tmp)
                .arg(&exe)
                .status()
                .map_err(|e| format!("cannot run {elev}: {e}"))?;
            if !status.success() {
                return Err(format!("failed to install the update (exit {status})"));
            }
        } else {
            return Err(format!(
                "cannot write to {}: install pac to a writable location or run as root",
                exe.display()
            ));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&exe, fs::Permissions::from_mode(0o755));
    }
    let _ = fs::remove_file(&tmp);
    println!("[pac] updated to {latest_plain}. Restart pac to use it.");
    let _ = backup;
    Ok(true)
}

fn json_objects(text: &str) -> Vec<String> {
    // Extract each asset object by locating "browser_download_url" markers and
    // walking back to the enclosing braces.
    let mut out = Vec::new();
    let marker = "browser_download_url";
    let mut search_from = 0usize;
    while let Some(pos) = text[search_from..].find(marker) {
        let abs = search_from + pos;
        // walk back to opening brace
        let mut depth = 0i32;
        let mut open = None;
        for i in (0..abs).rev() {
            match text.as_bytes()[i] {
                b'}' => depth += 1,
                b'{' => {
                    if depth == 0 {
                        open = Some(i);
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
        }
        // walk forward to closing brace
        let mut depth = 0i32;
        let mut close = None;
        for i in abs..text.len() {
            match text.as_bytes()[i] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        if let (Some(o), Some(c)) = (open, close) {
            out.push(text[o..=c].to_string());
        }
        search_from = abs + marker.len();
    }
    // Deduplicate
    out.sort();
    out.dedup();
    out
}

pub fn json_field(obj: &str, key: &str) -> String {
    let needle = format!("\"{key}\":");
    let Some(pos) = obj.find(&needle) else {
        return String::new();
    };
    let rest = obj[pos + needle.len()..].trim_start();
    if let Some(after) = rest.strip_prefix('"') {
        let end = after.find('"').unwrap_or(after.len());
        return after[..end].to_string();
    }
    let end = rest
        .find(|c: char| c == ',' || c == '}' || c.is_whitespace())
        .unwrap_or(rest.len());
    rest[..end].trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_update_compares_versions() {
        assert!(needs_update("0.2.0", "0.3.0"));
        assert!(!needs_update("0.3.0", "0.3.0"));
        assert!(!needs_update("0.3.1", "0.3.0"));
        assert!(needs_update("0.9.9", "0.10.0"));
    }

    #[test]
    fn strip_v_works() {
        assert_eq!(strip_v("v0.3.0"), "0.3.0");
        assert_eq!(strip_v("0.3.0"), "0.3.0");
    }

    #[test]
    fn json_field_extracts() {
        let obj = r#"{"tag_name":"v0.3.0","name":"pac"}"#;
        assert_eq!(json_field(obj, "tag_name"), "v0.3.0");
        assert_eq!(json_field(obj, "name"), "pac");
    }
}
