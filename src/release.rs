//! Build release binaries and create a GitHub release.
//!
//! Usage: pac release [version] [--tag T] [--notes TEXT] [--notes-file F]
//!         [--repo owner/name] [--asset PATH]... [--target TRIPLE] [--no-build]
//!         [--draft] [--prerelease] [--dry-run] [-y]
//!
//! Prefers the `gh` CLI; falls back to the GitHub REST API with curl and a
//! GITHUB_TOKEN/GH_TOKEN token.

use std::fs;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::downloader;

pub struct Options {
    pub version: Option<String>,
    pub tag: Option<String>,
    pub notes: Option<String>,
    pub notes_file: Option<PathBuf>,
    pub repo: Option<String>,
    pub assets: Vec<PathBuf>,
    pub no_build: bool,
    pub target: Option<String>,
    pub draft: bool,
    pub prerelease: bool,
    pub dry_run: bool,
    pub yes: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            version: None,
            tag: None,
            notes: None,
            notes_file: None,
            repo: None,
            assets: Vec::new(),
            no_build: false,
            target: None,
            draft: false,
            prerelease: false,
            dry_run: false,
            yes: false,
        }
    }
}

pub fn parse_args(args: &[String], dry_run: bool, yes: bool) -> Result<Options, String> {
    let mut opts = Options {
        dry_run,
        yes,
        ..Default::default()
    };
    let mut i = 0usize;
    while i < args.len() {
        let (flag, inline) = split_flag(&args[i]);
        let take = |i: &mut usize, flag: &str| -> Result<String, String> {
            if let Some(v) = inline {
                return Ok(v.to_string());
            }
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| format!("{flag} requires a value"))
        };
        match flag {
            "--notes" => opts.notes = Some(take(&mut i, "--notes")?),
            "--notes-file" => {
                opts.notes_file = Some(PathBuf::from(take(&mut i, "--notes-file")?));
            }
            "--repo" => opts.repo = Some(take(&mut i, "--repo")?),
            "--asset" => opts.assets.push(PathBuf::from(take(&mut i, "--asset")?)),
            "--target" => opts.target = Some(take(&mut i, "--target")?),
            "--tag" => opts.tag = Some(take(&mut i, "--tag")?),
            "--draft" => opts.draft = true,
            "--prerelease" => opts.prerelease = true,
            "--no-build" => opts.no_build = true,
            "--dry-run" => opts.dry_run = true,
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown release option '{other}' (try 'pac help release')"
                ))
            }
            other => {
                if opts.version.is_some() {
                    return Err(format!("unexpected argument '{other}' (version already set)"));
                }
                opts.version = Some(other.to_string());
            }
        }
        i += 1;
    }
    Ok(opts)
}

fn split_flag(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
        _ => (arg, None),
    }
}

pub fn run(args: &[String], dry_run: bool, yes: bool) -> Result<String, String> {
    let opts = parse_args(args, dry_run, yes)?;
    let (_version, tag) = resolve_version(&opts)?;
    let repo = opts
        .repo
        .clone()
        .or_else(detect_repo)
        .ok_or("could not detect a GitHub remote; pass --repo owner/name")?;
    validate_repo(&repo)?;
    let (os, arch) = resolve_os_arch(&opts.target)?;
    let asset = asset_name(&os, &arch);

    if opts.dry_run {
        return Ok(dry_run_plan(&opts, &repo, &tag, &asset));
    }

    let notes = resolve_notes(&opts, &tag)?;
    ensure_tag_available(&tag, &repo)?;
    warn_if_dirty();

    let binary = if opts.no_build {
        let path = profile_binary(opts.target.as_deref());
        if !path.is_file() {
            return Err(format!(
                "built binary not found: {} (build once or omit --no-build)",
                path.display()
            ));
        }
        path
    } else {
        build_binary(opts.target.as_deref())?
    };

    let staging = Staging::new(&tag)?;
    let main_asset = staging.path().join(&asset);
    fs::copy(&binary, &main_asset).map_err(|e| {
        format!(
            "cannot copy {} to {}: {e}",
            binary.display(),
            main_asset.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&main_asset, fs::Permissions::from_mode(0o755));
    }
    let mut asset_paths = vec![main_asset];

    for extra in &opts.assets {
        if !extra.is_file() {
            return Err(format!("asset not found: {}", extra.display()));
        }
        let name = extra
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("invalid asset name: {}", extra.display()))?
            .to_string();
        if name == asset {
            return Err(format!("duplicate asset name '{name}'"));
        }
        let dest = staging.path().join(&name);
        fs::copy(extra, &dest).map_err(|e| format!("cannot stage {}: {e}", extra.display()))?;
        asset_paths.push(dest);
    }

    if !opts.yes {
        if !std::io::stdout().is_terminal() {
            return Err("refusing to create a release without a terminal; re-run with --yes".into());
        }
        print!("Create release {tag} with {} asset(s)? [Y/n] ", asset_paths.len());
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        let _ = std::io::stdin().read_line(&mut answer);
        let answer = answer.trim();
        if !answer.is_empty() && !answer.eq_ignore_ascii_case("y") {
            return Ok("aborted.".to_string());
        }
    }

    let title = format!("pac {tag}");
    let notes_path = staging.path().join("release-notes.md");
    fs::write(&notes_path, &notes).map_err(|e| e.to_string())?;

    let url = if downloader::command_exists("gh") {
        create_with_gh(
            &repo,
            &tag,
            &title,
            &notes_path,
            &asset_paths,
            opts.draft,
            opts.prerelease,
        )?
    } else {
        create_with_api(
            &repo,
            &tag,
            &title,
            &notes,
            &asset_paths,
            opts.draft,
            opts.prerelease,
        )?
    };
    Ok(format!("[pac] released {tag}: {url}"))
}

fn dry_run_plan(opts: &Options, repo: &str, tag: &str, asset: &str) -> String {
    let binary = profile_binary(opts.target.as_deref());
    let build = if opts.no_build {
        format!("skipped (using {})", binary.display())
    } else {
        match &opts.target {
            Some(t) => format!("cargo build --release --target {t} (binary: {})", binary.display()),
            None => format!("cargo build --release (binary: {})", binary.display()),
        }
    };
    let mut out = format!("[pac] release {tag} -> {repo}\n");
    out.push_str(&format!("[pac] build: {build}\n"));
    out.push_str(&format!("[pac] asset: {asset} <- {}\n", binary.display()));
    for extra in &opts.assets {
        out.push_str(&format!("[pac] asset: {}\n", extra.display()));
    }
    let notes = if opts.notes.is_some() {
        "provided with --notes"
    } else if opts.notes_file.is_some() {
        "read from --notes-file"
    } else {
        "git log since the previous tag"
    };
    out.push_str(&format!("[pac] notes: {notes}\n"));
    let tool = if downloader::command_exists("gh") {
        "gh release create"
    } else {
        "curl (GitHub API)"
    };
    out.push_str(&format!(
        "[pac] would run: {tool} {tag} --repo {repo} --title pac {tag}\n"
    ));
    out.push_str("[pac] dry run: nothing was built or uploaded.\n");
    out
}

fn resolve_version(opts: &Options) -> Result<(String, String), String> {
    match (&opts.tag, &opts.version) {
        (Some(tag), Some(version)) => {
            let version = normalize_version(version)?;
            let tag = validate_tag(tag)?;
            if strip_v(&tag) != version {
                return Err(format!(
                    "--tag '{tag}' does not match version '{version}'; pass one or the other"
                ));
            }
            Ok((version, tag))
        }
        (Some(tag), None) => {
            let tag = validate_tag(tag)?;
            let version = strip_v(&tag);
            normalize_version(&version)?;
            Ok((version, tag))
        }
        (None, Some(version)) => {
            let version = normalize_version(version)?;
            Ok((version.clone(), format!("v{version}")))
        }
        (None, None) => {
            let version = cargo_version().ok_or_else(|| {
                "cannot read the version from Cargo.toml; pass one (e.g. pac release 0.3.3)"
                    .to_string()
            })?;
            let version = normalize_version(&version)?;
            Ok((version.clone(), format!("v{version}")))
        }
    }
}

fn normalize_version(input: &str) -> Result<String, String> {
    let raw = input.trim();
    let version = raw
        .strip_prefix('v')
        .or_else(|| raw.strip_prefix('V'))
        .unwrap_or(raw);
    if version.is_empty() {
        return Err("version cannot be empty".into());
    }
    let core = version
        .split(|c| c == '+' || c == '-')
        .next()
        .unwrap_or(version);
    let parts: Vec<&str> = core.split('.').collect();
    let valid = parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    if !valid {
        return Err(format!(
            "invalid version '{raw}' (expected major.minor.patch, e.g. 0.3.3)"
        ));
    }
    Ok(version.to_string())
}

fn validate_tag(tag: &str) -> Result<String, String> {
    let tag = tag.trim();
    if tag.is_empty() {
        return Err("release tag cannot be empty".into());
    }
    if tag.chars().any(|c| c.is_whitespace() || c == '\u{7f}') {
        return Err(format!("invalid release tag '{tag}'"));
    }
    Ok(tag.to_string())
}

fn strip_v(tag: &str) -> String {
    tag.strip_prefix('v')
        .or_else(|| tag.strip_prefix('V'))
        .unwrap_or(tag)
        .to_string()
}

fn resolve_notes(opts: &Options, tag: &str) -> Result<String, String> {
    if let Some(notes) = &opts.notes {
        return Ok(notes.clone());
    }
    if let Some(path) = &opts.notes_file {
        return fs::read_to_string(path)
            .map_err(|e| format!("cannot read notes file {}: {e}", path.display()));
    }
    auto_notes(tag)
}

fn auto_notes(tag: &str) -> Result<String, String> {
    let previous = Command::new("git")
        .args(["describe", "--tags", "--abbrev=0"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty() && s != tag);
    let range = match previous {
        Some(prev) => format!("{prev}..HEAD"),
        None => "HEAD".to_string(),
    };
    let log = Command::new("git")
        .args(["log", "--pretty=format:- %s", &range])
        .output();
    match log {
        Ok(o) if o.status.success() => {
            let body = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if body.is_empty() {
                Ok(format!("Release {tag}"))
            } else {
                Ok(format!("## pac {tag}\n\n{body}\n"))
            }
        }
        _ => Ok(format!("Release {tag}")),
    }
}

fn ensure_tag_available(tag: &str, repo: &str) -> Result<(), String> {
    let local = Command::new("git")
        .args(["rev-parse", "-q", "--verify", &format!("refs/tags/{tag}")])
        .output();
    if let Ok(o) = local {
        if o.status.success() {
            return Err(format!("tag '{tag}' already exists locally; choose a new version"));
        }
    }

    if downloader::command_exists("gh") {
        let check = Command::new("gh")
            .args(["release", "view", tag, "--repo", repo])
            .output();
        if let Ok(o) = check {
            if o.status.success() {
                return Err(format!(
                    "a GitHub release for '{tag}' already exists in {repo}"
                ));
            }
        }
    } else if let Some(token) = api_token() {
        let url = format!("https://api.github.com/repos/{repo}/releases/tags/{tag}");
        let check = Command::new("curl")
            .args([
                "-sS",
                "-o",
                "/dev/null",
                "-w",
                "%{http_code}",
                &url,
                "-H",
                &format!("Authorization: Bearer {token}"),
                "-H",
                "Accept: application/vnd.github+json",
            ])
            .output();
        if let Ok(o) = check {
            let status = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if status == "200" {
                return Err(format!(
                    "a GitHub release for '{tag}' already exists in {repo}"
                ));
            }
        }
    }
    Ok(())
}

fn warn_if_dirty() {
    if let Ok(o) = Command::new("git")
        .args(["status", "--porcelain"])
        .output()
    {
        if o.status.success() && !o.stdout.is_empty() {
            eprintln!("[pac] warning: the working tree has uncommitted changes");
        }
    }
}

fn build_binary(target: Option<&str>) -> Result<PathBuf, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let mut cmd = Command::new(&cargo);
    cmd.arg("build").arg("--release");
    if let Some(t) = target {
        cmd.arg("--target").arg(t);
    }
    println!("[pac] building...");
    let status = cmd.status().map_err(|e| format!("cannot run cargo: {e}"))?;
    if !status.success() {
        return Err("cargo build --release failed".into());
    }
    Ok(profile_binary(target))
}

fn profile_binary(target: Option<&str>) -> PathBuf {
    match target {
        Some(t) => PathBuf::from("target").join(t).join("release").join(exe_name()),
        None => PathBuf::from("target").join("release").join(exe_name()),
    }
}

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "pac.exe"
    } else {
        "pac"
    }
}

fn resolve_os_arch(target: &Option<String>) -> Result<(String, String), String> {
    match target {
        Some(t) => parse_triple(t),
        None => Ok((host_os(), host_arch())),
    }
}

fn parse_triple(triple: &str) -> Result<(String, String), String> {
    let parts: Vec<&str> = triple.split('-').collect();
    if parts.len() < 3 {
        return Err(format!("unsupported target triple '{triple}'"));
    }
    let os = if parts.iter().any(|p| p.eq_ignore_ascii_case("windows")) {
        "windows"
    } else if parts
        .iter()
        .any(|p| matches!(p.to_ascii_lowercase().as_str(), "darwin" | "macos" | "apple"))
    {
        "macos"
    } else if parts.iter().any(|p| p.eq_ignore_ascii_case("linux")) {
        "linux"
    } else {
        return Err(format!(
            "unsupported target triple '{triple}' (expected a Linux, macOS or Windows target)"
        ));
    };
    let arch = match parts[0] {
        "x86_64" | "amd64" => "x86_64",
        "aarch64" | "arm64" => "aarch64",
        "i686" | "i386" => "x86",
        "armv7l" | "armv7" | "armv6l" => "arm",
        other => other,
    };
    Ok((os.to_string(), arch.to_string()))
}

fn host_os() -> String {
    match std::env::consts::OS {
        "linux" => "linux",
        "macos" | "darwin" => "macos",
        "windows" => "windows",
        other => other,
    }
    .to_string()
}

fn host_arch() -> String {
    match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        "arm" => "arm",
        "i686" => "x86",
        other => other,
    }
    .to_string()
}

fn asset_name(os: &str, arch: &str) -> String {
    let ext = if os.eq_ignore_ascii_case("windows") {
        ".exe"
    } else {
        ""
    };
    format!("pac-{os}-{arch}{ext}")
}

struct Staging {
    dir: PathBuf,
}

impl Staging {
    fn new(tag: &str) -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!("pac-release-{}-{}", std::process::id(), tag));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create staging dir {}: {e}", dir.display()))?;
        Ok(Self { dir })
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn create_with_gh(
    repo: &str,
    tag: &str,
    title: &str,
    notes: &Path,
    assets: &[PathBuf],
    draft: bool,
    prerelease: bool,
) -> Result<String, String> {
    let mut cmd = Command::new("gh");
    cmd.arg("release")
        .arg("create")
        .arg(tag)
        .args(assets)
        .args(["--repo", repo])
        .args(["--title", title])
        .args(["--notes-file"])
        .arg(notes);
    if draft {
        cmd.arg("--draft");
    }
    if prerelease {
        cmd.arg("--prerelease");
    }
    let status = cmd.status().map_err(|e| format!("cannot run gh: {e}"))?;
    if !status.success() {
        return Err(format!("gh release create failed ({status})"));
    }
    Ok(format!("https://github.com/{repo}/releases/tag/{tag}"))
}

fn create_with_api(
    repo: &str,
    tag: &str,
    title: &str,
    notes: &str,
    assets: &[PathBuf],
    draft: bool,
    prerelease: bool,
) -> Result<String, String> {
    let token = api_token().ok_or(
        "GitHub token not found; set GITHUB_TOKEN (or install and authenticate gh)",
    )?;
    let body = format!(
        "{{\"tag_name\":{},\"name\":{},\"body\":{},\"draft\":{},\"prerelease\":{}}}",
        json_string(tag),
        json_string(title),
        json_string(notes),
        draft,
        prerelease
    );
    let body_path = std::env::temp_dir().join(format!("pac-release-body-{}.json", std::process::id()));
    fs::write(&body_path, body).map_err(|e| e.to_string())?;

    let result = (|| -> Result<String, String> {
        let url = format!("https://api.github.com/repos/{repo}/releases");
        let out = curl_run(&[
            "-sS".into(),
            "-f".into(),
            "-X".into(),
            "POST".into(),
            url,
            "-H".into(),
            format!("Authorization: Bearer {token}"),
            "-H".into(),
            "Accept: application/vnd.github+json".into(),
            "-H".into(),
            "User-Agent: pac".into(),
            "--data-binary".into(),
            format!("@{}", body_path.display()),
        ])?;
        let id = json_number(&out, "id")
            .ok_or_else(|| format!("could not parse the created release: {out}"))?;
        for asset in assets {
            let name = asset
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| format!("invalid asset name: {}", asset.display()))?;
            let url = format!(
                "https://api.github.com/repos/{repo}/releases/{id}/assets?name={}",
                urlencode(name)
            );
            curl_run(&[
                "-sS".into(),
                "-f".into(),
                "-X".into(),
                "POST".into(),
                url,
                "-H".into(),
                format!("Authorization: Bearer {token}"),
                "-H".into(),
                "Accept: application/vnd.github+json".into(),
                "-H".into(),
                "Content-Type: application/octet-stream".into(),
                "--data-binary".into(),
                format!("@{}", asset.display()),
            ])?;
        }
        Ok(format!("https://github.com/{repo}/releases/tag/{tag}"))
    })();

    let _ = fs::remove_file(&body_path);
    result
}

fn api_token() -> Option<String> {
    std::env::var("GITHUB_TOKEN")
        .ok()
        .filter(|t| !t.is_empty())
        .or_else(|| std::env::var("GH_TOKEN").ok().filter(|t| !t.is_empty()))
}

fn curl_run(args: &[String]) -> Result<String, String> {
    let out = Command::new("curl")
        .args(args)
        .output()
        .map_err(|e| format!("cannot run curl: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "curl failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_number(object: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":");
    let pos = object.find(&needle)?;
    let rest = object[pos + needle.len()..].trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

fn urlencode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn detect_repo() -> Option<String> {
    let out = Command::new("git")
        .args(["remote", "get-url", "origin"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_github_repo(&String::from_utf8_lossy(&out.stdout))
}

pub fn parse_github_repo(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches(".git");
    let (path, ssh) = if let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    {
        let mut parts = rest.splitn(2, '/');
        let host = parts.next()?;
        let path = parts.next()?;
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        (path, false)
    } else if let Some(rest) = url.strip_prefix("git@github.com:") {
        (rest, true)
    } else if let Some(rest) = url.strip_prefix("ssh://git@github.com/") {
        (rest, true)
    } else {
        return None;
    };
    let _ = ssh;
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() != 2 {
        return None;
    }
    Some(format!("{}/{}", parts[0], parts[1]))
}

fn cargo_version() -> Option<String> {
    let text = fs::read_to_string("Cargo.toml").ok()?;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("version") {
            let rest = rest.trim().strip_prefix('=')?.trim();
            let rest = rest.trim_start_matches('"').trim_end_matches('"');
            return if rest.is_empty() { None } else { Some(rest.to_string()) };
        }
    }
    None
}
fn validate_repo(repo: &str) -> Result<(), String> {
    let mut parts = repo.split('/');
    let owner = parts.next().unwrap_or("");
    let name = parts.next().unwrap_or("");
    if parts.next().is_some() || owner.is_empty() || name.is_empty() {
        return Err(format!("invalid --repo '{repo}' (expected owner/name)"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_versions() {
        assert_eq!(normalize_version("0.3.3").unwrap(), "0.3.3");
        assert_eq!(normalize_version("v0.3.3").unwrap(), "0.3.3");
        assert_eq!(normalize_version("V0.3.3-rc.1").unwrap(), "0.3.3-rc.1");
        assert_eq!(normalize_version("1.2.3+build.5").unwrap(), "1.2.3+build.5");
    }

    #[test]
    fn rejects_bad_versions() {
        assert!(normalize_version("").is_err());
        assert!(normalize_version("1.2").is_err());
        assert!(normalize_version("nope").is_err());
        assert!(normalize_version("1.2.3.4").is_err());
    }

    #[test]
    fn parses_github_remote_urls() {
        assert_eq!(
            parse_github_repo("https://github.com/xdevlinuxuser/pac.git").as_deref(),
            Some("xdevlinuxuser/pac")
        );
        assert_eq!(
            parse_github_repo("git@github.com:xdevlinuxuser/pac.git").as_deref(),
            Some("xdevlinuxuser/pac")
        );
        assert_eq!(
            parse_github_repo("ssh://git@github.com/xdevlinuxuser/pac.git").as_deref(),
            Some("xdevlinuxuser/pac")
        );
        assert_eq!(parse_github_repo("https://example.com/a/b.git"), None);
    }

    #[test]
    fn names_assets_per_platform() {
        assert_eq!(asset_name("linux", "x86_64"), "pac-linux-x86_64");
        assert_eq!(asset_name("macos", "aarch64"), "pac-macos-aarch64");
        assert_eq!(asset_name("windows", "x86_64"), "pac-windows-x86_64.exe");
    }

    #[test]
    fn parses_target_triples() {
        assert_eq!(parse_triple("x86_64-unknown-linux-gnu").unwrap(), ("linux".to_string(), "x86_64".to_string()));
        assert_eq!(parse_triple("aarch64-apple-darwin").unwrap(), ("macos".to_string(), "aarch64".to_string()));
        assert_eq!(parse_triple("x86_64-pc-windows-msvc").unwrap(), ("windows".to_string(), "x86_64".to_string()));
        assert!(parse_triple("plan9-amd64-unknown").is_err());
    }

    #[test]
    fn escapes_json_strings() {
        assert_eq!(json_string("a\nb\"c\\d"), "\"a\\nb\\\"c\\\\d\"");
    }

    #[test]
    fn parses_release_arguments() {
        let args: Vec<String> = vec![
            "0.3.3".to_string(),
            "--draft".into(),
            "--notes".into(),
            "hello".into(),
            "--asset=./extra.deb".into(),
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        let opts = parse_args(&args, false, false).unwrap();
        assert_eq!(opts.version.as_deref(), Some("0.3.3"));
        assert!(opts.draft);
        assert_eq!(opts.notes.as_deref(), Some("hello"));
        assert_eq!(opts.assets, vec![PathBuf::from("./extra.deb")]);
    }

    #[test]
    fn rejects_unknown_release_options() {
        let args: Vec<String> = vec!["--bogus".into()];
        assert!(parse_args(&args, false, false).is_err());
    }
}