//! Native AUR support (no paru/yay required): search via the AUR RPC and
//! build/install via git + makepkg, with animated progress.

use std::fs;
use std::process::Command;

use crate::downloader::{self, Spinner};

pub fn chaotic_enabled() -> bool {
    std::path::Path::new("/etc/pacman.d/chaotic.conf").exists()
}

/// Ensure the Chaos-AUR repository is configured and the package DB is synced.
pub fn ensure_chaotic() -> Result<(), String> {
    if !downloader::command_exists("pacman") {
        return Err("Chaotic-AUR is only available on Arch-based systems".into());
    }
    let conf = "[chaotic]\nSigLevel = PackageRequired\nServer = https://chaotic.cx/$arch/chaotic/packages\n";
    let script = format!(
        "mkdir -p /etc/pacman.d && printf '%s' '{conf}' > /etc/pacman.d/chaotic.conf && pacman -Sy"
    );
    crate::runner::run_script(&script).map_err(|e| e.to_string())?;
    Ok(())
}

/// Search the Chaos-AUR repository with pacman and print matches.
pub fn search_chaotic(term: &str) -> Result<usize, String> {
    if !downloader::command_exists("pacman") {
        return Err("Chaotic-AUR is only available on Arch-based systems".into());
    }
    let out = Command::new("pacman")
        .args(["-Ss", term])
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    println!("Chaotic-AUR matches for '{term}':");
    print!("{text}");
    Ok(if text.trim().is_empty() { 0 } else { 1 })
}

/// Install a package from the Chaos-AUR repository (syncs the repo first).
pub fn install_chaotic(pkg: &str, noconfirm: bool) -> Result<(), String> {
    ensure_chaotic()?;
    let flag = if noconfirm { "--noconfirm" } else { "" };
    let code = crate::runner::run_script(&format!("pacman -S {flag} {pkg}"))
        .map_err(|e| e.to_string())?;
    if code != 0 {
        return Err(format!("pacman failed to install {pkg} from Chaos-AUR"));
    }
    Ok(())
}

/// Search the AUR RPC and, optionally, the Chaos-AUR repository.
pub fn search(term: &str, include_chaotic: bool) -> Result<(), String> {
    if term.trim().is_empty() {
        return Err("aur search requires a query".into());
    }
    let url = format!(
        "https://aur.archlinux.org/rpc/v5/search/{}",
        url_encode(term)
    );
    let tmp = std::env::temp_dir().join("pac-aur-search.json");
    let tmp_str = tmp.to_string_lossy().into_owned();
    downloader::download(&url, &tmp_str)?;
    let text = fs::read_to_string(&tmp).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&tmp);

    // Minimal JSON extraction (no serde): find "results":[...] objects.
    let mut found = 0usize;
    for obj in split_objects(&text) {
        let name = field(&obj, "Name");
        if name.is_empty() {
            continue;
        }
        let version = field(&obj, "Version");
        let desc = field(&obj, "Description");
        let votes = field(&obj, "NumVotes");
        let ood = field(&obj, "OutOfDate");
        let ood_flag = if ood == "null" || ood.is_empty() {
            ""
        } else {
            " [out of date]"
        };
        println!(
            "\x1b[1m{}\x1b[0m \x1b[33m{}\x1b[0m (votes: {}){}",
            name, version, votes, ood_flag
        );
        if !desc.is_empty() {
            println!("    {desc}");
        }
        found += 1;
    }
    if found == 0 && !include_chaotic {
        println!("No AUR packages matched '{term}'.");
    } else if found == 0 {
        println!("No AUR packages matched '{term}' (checking Chaos-AUR...).");
    } else {
        println!("\n{found} AUR result(s). Install with: pac --aur install <name>");
    }
    if include_chaotic {
        search_chaotic(term)?;
    }
    Ok(())
}

/// Clone an AUR package, build it with makepkg and install the resulting package.
/// When `prefer_chaotic` is set, try the Chaos-AUR repo first and fall back to
/// building from the AUR.
pub fn install(pkg: &str, noconfirm: bool, prefer_chaotic: bool) -> Result<(), String> {
    if prefer_chaotic {
        match install_chaotic(pkg, noconfirm) {
            Ok(()) => return Ok(()),
            Err(e) => eprintln!(
                "[pac] Chaotic-AUR install failed ({e}); falling back to building from the AUR."
            ),
        }
    }
    if !downloader::command_exists("git") {
        return Err("git is required to build AUR packages".into());
    }
    if !downloader::command_exists("makepkg") {
        return Err("makepkg is required to build AUR packages (install base-devel)".into());
    }
    let work = std::env::temp_dir().join(format!("pac-aur-{pkg}"));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;

    let mut spinner = Spinner::start(format!("Cloning {pkg} from AUR"));
    let clone = Command::new("git")
        .args([
            "clone",
            "--depth",
            "1",
            &format!("https://aur.archlinux.org/{pkg}.git"),
            work.to_str().unwrap(),
        ])
        .status();
    let clone_msg = if clone.as_ref().map(|s| s.success()).unwrap_or(false) {
        format!("Cloned {pkg}")
    } else {
        "clone failed".to_string()
    };
    spinner.stop(Some(&clone_msg));
    if !clone.map(|s| s.success()).unwrap_or(false) {
        let _ = fs::remove_dir_all(&work);
        return Err(format!("failed to clone {pkg} from AUR"));
    }

    let mut makepkg_args = vec!["-si"];
    if noconfirm {
        makepkg_args.push("--noconfirm");
    }
    let status = Command::new("makepkg")
        .args(&makepkg_args)
        .current_dir(&work)
        .status()
        .map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&work);
    if !status.success() {
        return Err(format!("makepkg failed for {pkg}"));
    }
    println!("[pac] Installed {pkg} from AUR.");
    Ok(())
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// Extract each object from the `"results"` array of an AUR RPC response.
fn split_objects(text: &str) -> Vec<String> {
    let Some(rp) = text.find("\"results\"") else {
        return Vec::new();
    };
    let Some(open) = text[rp..].find('[') else {
        return Vec::new();
    };
    let start = rp + open;
    let bytes = text.as_bytes();
    let mut objs = Vec::new();
    let mut depth: i32 = 0;
    let mut obj_start: Option<usize> = None;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'[' => {
                if obj_start.is_none() && depth == 0 {
                    depth = 1;
                    i += 1;
                    continue;
                }
                depth += 1;
            }
            b']' => {
                if obj_start.is_none() && depth == 1 {
                    break;
                }
                depth -= 1;
            }
            b'{' => {
                if obj_start.is_none() && depth == 1 {
                    obj_start = Some(i);
                }
                depth += 1;
            }
            b'}' => {
                depth -= 1;
                if obj_start.is_some() && depth == 1 {
                    if let Some(s) = obj_start {
                        objs.push(text[s..=i].to_string());
                    }
                    obj_start = None;
                }
            }
            _ => {}
        }
        i += 1;
    }
    objs
}

fn field(obj: &str, key: &str) -> String {
    let needle = format!("\"{key}\":");
    let Some(pos) = obj.find(&needle) else {
        return String::new();
    };
    let rest = &obj[pos + needle.len()..];
    let rest = rest.trim_start();
    if let Some(after_quote) = rest.strip_prefix('"') {
        let end = after_quote.find('"').unwrap_or(after_quote.len());
        after_quote[..end].to_string()
    } else {
        // number / null / boolean
        let end = rest
            .find(|c: char| c == ',' || c == '}' || c.is_whitespace())
            .unwrap_or(rest.len());
        rest[..end].trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_encode_handles_spaces_and_symbols() {
        assert_eq!(url_encode("hello world"), "hello+world");
        assert_eq!(url_encode("a/b"), "a%2Fb");
    }

    #[test]
    fn split_objects_extracts_top_level_objects() {
        let text = r#"{"results":[{"Name":"foo","Version":"1.0"},{"Name":"bar","Version":"2.0"}]}"#;
        let objs = split_objects(text);
        assert_eq!(objs.len(), 2);
        assert!(objs[0].contains("\"foo\""));
    }

    #[test]
    fn field_extracts_string_and_number() {
        let obj = r#"{"Name":"firefox","NumVotes":42,"OutOfDate":null}"#;
        assert_eq!(field(obj, "Name"), "firefox");
        assert_eq!(field(obj, "NumVotes"), "42");
        assert_eq!(field(obj, "OutOfDate"), "null");
        assert_eq!(field(obj, "Missing"), "");
    }
}
