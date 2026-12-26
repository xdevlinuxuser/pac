//! Executing translated commands, including elevation, dry runs and queries.

use std::fmt;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::Command;

use crate::backends::{find_in_path, Backend, BackendKind, Kind, PackageCommand};
use crate::cli::Cli;
use crate::config::Config;
use crate::downloader;
use crate::optional;
use crate::setup::{self, is_root, shell_quote, Shell};

#[derive(Debug)]
pub struct RunnerError(pub String);

impl fmt::Display for RunnerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

pub fn run(cmd: &PackageCommand, cli: &Cli, config: &Config) -> Result<i32, RunnerError> {
    if cmd.backend.refuses_root() && is_root() && !cli.opts.dry_run {
        return Err(RunnerError(format!(
            "{} refuses to run as root; run pac as a normal user",
            cmd.backend.label()
        )));
    }

    let mode = optional::resolve_mode(cli, config);
    if !optional::is_valid_mode(&mode) {
        return Err(RunnerError(format!(
            "invalid optional_deps mode '{mode}' (use ask, never, all)"
        )));
    }

    let mut program = cmd
        .aux_program
        .clone()
        .unwrap_or_else(|| cmd.program.clone());
    let mut args = cmd.args.clone();

    // Discover optional dependencies for installs before running the backend.
    if !cmd.install_targets.is_empty() && mode != "never" {
        let interactive = io::stdin().is_terminal();
        let should_query = mode == "all" || (mode == "ask" && interactive && !cli.opts.dry_run);
        if should_query {
            let backend = Backend::new(cmd.backend, cmd.program.clone());
            let deps = optional::collect(&backend, &cmd.install_targets);
            let selected = optional::select(&deps, &mode, cli).map_err(RunnerError)?;
            args.extend(selected);
        } else if mode == "ask" && !interactive && cli.opts.optional.is_some() && !cli.opts.quiet {
            eprintln!("[pac] --optional ask needs an interactive terminal; skipping optional deps");
        } else if mode == "ask" && cli.opts.dry_run && cli.opts.verbose && !cli.opts.quiet {
            eprintln!("[pac] dry-run: use --with-optional to preview optional deps");
        }
    }

    if cmd.kind == Kind::Autoremove {
        if let Some((query_program, query_args)) = &cmd.orphan_query {
            let orphans = query_packages(query_program, query_args)?;
            if orphans.is_empty() {
                if !cli.opts.quiet {
                    println!("No orphan packages to remove.");
                }
                return Ok(0);
            }
            args.extend(orphans);
        }
    }

    let needs_root = cmd.mutating && cmd.backend.needs_root() && cfg!(unix);
    let elevate = needs_root && !is_root() && std::env::var_os("PAC_NO_AUTO_SUDO").is_none();
    let elevator = if elevate {
        Some(find_elevator()?)
    } else {
        None
    };

    let display = match &elevator {
        Some(elev) => format!("{elev} {}", display_command(&program, &args)),
        None => display_command(&program, &args),
    };

    if cli.opts.dry_run {
        println!("{display}");
        return Ok(0);
    }

    prime_and_announce(elevator.as_deref(), &display, cli.opts.verbose)?;

    if let Some(elev) = elevator {
        args.insert(0, program);
        program = elev;
    }

    if cmd.kind == Kind::Count {
        let output = Command::new(&program)
            .args(&args)
            .output()
            .map_err(|e| RunnerError(format!("cannot run {program}: {e}")))?;
        if !output.status.success() {
            return Ok(exit_code(output.status.code()));
        }
        let count = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();
        println!("{count}");
        return Ok(0);
    }

    run_animated(&program, &args, verb_for(cmd))
}

/// Run a privileged shell script (used by setup/chaotic helpers), elevating
/// when needed. Returns the exit code.
pub fn run_script(script: &str) -> Result<i32, RunnerError> {
    let needs_root = !is_root() && std::env::var_os("PAC_NO_AUTO_SUDO").is_none();
    let elev = if needs_root {
        Some(find_elevator()?)
    } else {
        None
    };
    let announce = match &elev {
        Some(e) => format!("{e} sh -c {script}"),
        None => script.to_string(),
    };
    prime_and_announce(elev.as_deref(), &announce, false)?;
    let args: Vec<String> = vec!["-c".into(), script.to_string()];
    let out = match &elev {
        Some(e) => Command::new(e).arg("sh").args(&args).status(),
        None => Command::new("sh").args(&args).status(),
    }
    .map_err(|e| RunnerError(format!("cannot run script: {e}")))?;
    Ok(exit_code(out.code()))
}

/// Prime credentials (prompting for a password first) and announce the command
/// right before executing it. For elevated commands this ensures the password
/// prompt appears before the "running" line.
fn prime_and_announce(
    elevator: Option<&str>,
    display: &str,
    verbose: bool,
) -> Result<(), RunnerError> {
    match elevator {
        Some(e) => {
            let is_sudo = std::path::Path::new(e)
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n == "sudo")
                .unwrap_or(false);
            if is_sudo && io::stdin().is_terminal() {
                let status = Command::new(e)
                    .arg("-v")
                    .status()
                    .map_err(|err| RunnerError(format!("cannot run sudo: {err}")))?;
                if !status.success() {
                    return Err(RunnerError("authentication cancelled or failed".into()));
                }
            }
            eprintln!("[pac] running: {display}");
        }
        None => {
            if verbose {
                eprintln!("[pac] running: {display}");
            }
        }
    }
    Ok(())
}

fn verb_for(cmd: &PackageCommand) -> &'static str {
    let joined = cmd.args.join(" ");
    if joined.contains("install") || joined.contains(" -S") || joined.contains(" add") {
        "Installing"
    } else if joined.contains("remove") || joined.contains(" -R") || joined.contains(" purge") {
        "Removing"
    } else if joined.contains("upgrade") || joined.contains(" -Syu") || joined.contains(" -Syu") {
        "Upgrading"
    } else {
        "Running"
    }
}

fn run_animated(program: &str, args: &[String], verb: &str) -> Result<i32, RunnerError> {
    let mut spinner = downloader::Spinner::start(verb);
    let out = Command::new(program)
        .args(args)
        .status()
        .map_err(|e| RunnerError(format!("cannot run {program}: {e}")))?;
    let code = exit_code(out.code());
    if code == 0 {
        spinner.stop(Some(&format!("{verb} done")));
    } else {
        spinner.stop(Some("failed"));
    }
    Ok(code)
}

fn find_elevator() -> Result<String, RunnerError> {
    if let Ok(bin) = std::env::var("PAC_SUDO_BIN") {
        if !bin.is_empty() {
            return Ok(bin);
        }
    }
    for candidate in ["sudo", "doas"] {
        if find_in_path(candidate) {
            return Ok(candidate.to_string());
        }
    }
    Err(RunnerError(
        "root privileges required: run as root or install sudo/doas".into(),
    ))
}

pub fn show_history(
    count: usize,
    default_log: Option<&str>,
    cli: &Cli,
) -> Result<i32, RunnerError> {
    let path = std::env::var_os("PAC_LOG")
        .map(std::path::PathBuf::from)
        .or_else(|| default_log.map(std::path::PathBuf::from))
        .ok_or_else(|| {
            RunnerError(
                "history is not available for this backend (set PAC_LOG to a log file)".into(),
            )
        })?;
    let text = fs::read_to_string(&path)
        .map_err(|e| RunnerError(format!("cannot read {}: {e}", path.display())))?;
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(count);
    let grep = cli.opts.grep.as_deref().map(|s| s.to_ascii_lowercase());
    let filter_by_type =
        cli.opts.history_install || cli.opts.history_remove || cli.opts.history_upgrade;

    for line in &lines[start..] {
        let lower = line.to_ascii_lowercase();
        if filter_by_type && !history_matches_type(&lower, cli) {
            continue;
        }
        if let Some(pattern) = &grep {
            if !lower.contains(pattern) {
                continue;
            }
        }
        println!("{line}");
    }
    Ok(0)
}

fn history_matches_type(line: &str, cli: &Cli) -> bool {
    let line = line.to_ascii_lowercase();
    let line = line.as_str();
    (cli.opts.history_install && (line.contains("install") || line.contains("added:")))
        || (cli.opts.history_remove
            && (line.contains("remove") || line.contains("erase") || line.contains("delete")))
        || (cli.opts.history_upgrade && (line.contains("upgrad") || line.contains("update")))
}

pub fn show_optional(backend: &Backend, packages: &[String]) -> Result<i32, RunnerError> {
    if packages.is_empty() {
        return Err(RunnerError(
            "optional requires at least one package name".into(),
        ));
    }
    if backend.optional_info_command("x").is_none() {
        return Err(RunnerError(format!(
            "optional dependencies are not exposed by {} (use --backend to pick another)",
            backend.kind.label()
        )));
    }
    let deps = optional::collect(backend, packages);
    if deps.is_empty() {
        println!(
            "No optional dependencies found for {}.",
            packages.join(", ")
        );
        return Ok(0);
    }
    println!("Optional dependencies for {}:", packages.join(", "));
    for dep in deps {
        let status = if dep.installed { " [installed]" } else { "" };
        if dep.description.is_empty() {
            println!("  {}{}", dep.name, status);
        } else {
            println!("  {}: {}{}", dep.name, dep.description, status);
        }
    }
    Ok(0)
}

pub fn show_why(backend: &Backend, package: &str) -> Result<i32, RunnerError> {
    let Some((program, args)) = backend.reverse_deps_command(package) else {
        return Err(RunnerError(format!(
            "reverse dependency lookup is not supported by {} (use --backend to pick another)",
            backend.kind.label()
        )));
    };
    let output = Command::new(&program)
        .args(&args)
        .output()
        .map_err(|e| RunnerError(format!("cannot run {program}: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if output.stdout.is_empty() && output.status.code() == Some(1) {
            println!("No installed packages depend on {package}.");
            return Ok(0);
        }
        return Err(RunnerError(format!("{program} query failed: {stderr}")));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<String> = match backend.kind {
        BackendKind::Pacman => optional::collect_field(&text, &["Required By"])
            .into_iter()
            .flat_map(|l| {
                l.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("None"))
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .collect(),
        BackendKind::Apt => {
            let mut after_header = false;
            let mut found = Vec::new();
            for line in text.lines() {
                if line.trim().eq_ignore_ascii_case("Reverse Depends:") {
                    after_header = true;
                    continue;
                }
                if after_header && line.starts_with(char::is_whitespace) {
                    for part in line.trim().split('|') {
                        let name = part.trim().trim_start_matches('*').trim();
                        if !name.is_empty() {
                            found.push(name.to_string());
                        }
                    }
                }
            }
            found
        }
        _ => text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect(),
    };
    let mut seen = std::collections::BTreeSet::new();
    let unique: Vec<String> = lines
        .into_iter()
        .filter(|l| seen.insert(l.clone()))
        .collect();
    if unique.is_empty() {
        println!("No installed packages depend on {package}.");
    } else {
        println!("Packages depending on {package}:");
        for line in unique {
            println!("  {line}");
        }
    }
    Ok(0)
}

/// Install a local archive (.deb, .rpm, .pkg.tar.zst/.xz/.gz) or download it
/// from a URL, using the platform's package tooling, with progress animations.
pub fn archive_install(target: &str, noconfirm: bool, dry_run: bool) -> Result<i32, RunnerError> {
    let lower = target.to_ascii_lowercase();
    let kind = if lower.ends_with(".deb") {
        ArchiveKind::Deb
    } else if lower.ends_with(".rpm") {
        ArchiveKind::Rpm
    } else if lower.ends_with(".pkg.tar.zst")
        || lower.ends_with(".pkg.tar.xz")
        || lower.ends_with(".pkg.tar.gz")
        || lower.ends_with(".pkg.tar")
    {
        ArchiveKind::Arch
    } else {
        return Err(RunnerError(format!(
            "unsupported package archive (expected .deb/.rpm/.pkg.tar.zst/.xz/.gz): {target}"
        )));
    };
    archive_install_kind(target, kind, noconfirm, dry_run)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArchiveKind {
    Deb,
    Rpm,
    Arch,
}

fn archive_install_kind(
    target: &str,
    kind: ArchiveKind,
    noconfirm: bool,
    dry_run: bool,
) -> Result<i32, RunnerError> {
    let ext = match kind {
        ArchiveKind::Deb => "deb",
        ArchiveKind::Rpm => "rpm",
        ArchiveKind::Arch => "pkg.tar.zst",
    };
    let local = std::env::temp_dir().join(format!("pac-archive-{}", std::process::id()));
    fs::create_dir_all(&local).map_err(|e| RunnerError(e.to_string()))?;
    let archive;
    let path: String;
    if target.starts_with("http://") || target.starts_with("https://") {
        archive = local.join(format!("package.{ext}"));
        let path_str = archive.to_str().unwrap().to_string();
        if dry_run {
            println!("curl -fL -o {path_str} {target}");
            return Ok(0);
        }
        downloader::download(target, &path_str).map_err(RunnerError)?;
        path = path_str;
    } else {
        path = target.to_string();
        if !std::path::Path::new(&path).is_file() {
            return Err(RunnerError(format!("package not found: {path}")));
        }
    }

    let (install_cmd, repair_cmd, label) = match kind {
        ArchiveKind::Deb => (
            format!("dpkg -i {path}"),
            "apt-get install -f -y".to_string(),
            "deb",
        ),
        ArchiveKind::Rpm => {
            if downloader::command_exists("dnf") {
                (format!("dnf install -y {path}"), String::new(), "rpm/dnf")
            } else {
                (format!("rpm -Uvh {path}"), String::new(), "rpm")
            }
        }
        ArchiveKind::Arch => (format!("pacman -U {path}"), String::new(), "arch"),
    };
    let inner = if repair_cmd.is_empty() {
        install_cmd
    } else {
        format!("{install_cmd} && {repair_cmd}")
    };
    let display = if noconfirm && matches!(kind, ArchiveKind::Deb) {
        inner.replace("-i ", "-i --force-confold ")
    } else {
        inner.clone()
    };
    if dry_run {
        println!("{display}");
        return Ok(0);
    }

    let needs_root = !is_root() && std::env::var_os("PAC_NO_AUTO_SUDO").is_none();
    let elev = if needs_root {
        Some(find_elevator()?)
    } else {
        None
    };
    println!("Installing {label} package: {path}");
    let announce = match &elev {
        Some(e) => format!("{e} sh -c {display}"),
        None => display.clone(),
    };
    prime_and_announce(elev.as_deref(), &announce, false)?;
    let mut spinner = downloader::Spinner::start(format!("Installing {label}"));
    let shell_args: Vec<String> = vec!["-c".into(), display.clone()];
    let out = match &elev {
        Some(e) => Command::new(e).arg("sh").args(&shell_args).status(),
        None => Command::new("sh").args(&shell_args).status(),
    };
    let code = match out {
        Ok(status) => exit_code(status.code()),
        Err(e) => {
            spinner.stop(Some("failed to start installer"));
            return Err(RunnerError(format!("cannot run installer: {e}")));
        }
    };
    if code == 0 {
        spinner.stop(Some("installed successfully"));
    } else {
        spinner.stop(Some("install failed"));
    }
    Ok(code)
}

/// Install a local `.deb` (or download one from a URL) via dpkg, then resolve
/// dependencies with apt-get. Returns the process exit code.
pub fn show_stats(backend: &Backend) -> Result<i32, RunnerError> {
    let installed = backend
        .installed_command()
        .and_then(|(p, a)| run_lines(&p, &a).ok())
        .map(|v| v.len());
    let explicit = backend
        .explicit_command()
        .and_then(|(p, a)| run_lines(&p, &a).ok())
        .map(|v| v.len());
    let orphans = match backend.kind {
        BackendKind::Pacman => run_lines(&backend.program, &["-Qtdq".into()])
            .ok()
            .map(|v| ("Orphans", v.len())),
        BackendKind::Apt => run_lines("apt-mark", &["showauto".into()])
            .ok()
            .map(|v| ("Auto-installed", v.len())),
        _ => None,
    };
    let cache_bytes: u64 = backend.cache_dirs().iter().map(|dir| dir_size(dir)).sum();

    println!("pac stats — {} ({})", backend.kind.label(), backends_os());
    if let Some(n) = installed {
        println!("Installed packages: {n}");
    }
    if let Some(n) = explicit {
        println!("Explicitly installed: {n}");
    }
    if let Some((label, n)) = orphans {
        println!("{label}: {n}");
    }
    println!("Cache size: {}", human_size(cache_bytes));

    if let Some((program, args)) = backend.package_sizes_command() {
        let sizes =
            parse_package_sizes(backend.kind, &run_text(&program, &args).unwrap_or_default());
        if !sizes.is_empty() {
            println!("Largest installed packages:");
            for (name, kib) in sizes.into_iter().take(10) {
                println!("  {:<28} {}", name, human_size(kib.saturating_mul(1024)));
            }
        }
    }
    Ok(0)
}

pub fn doctor(config: &Config, cli: &Cli) -> Result<i32, RunnerError> {
    let mut failures = 0;
    let warn = |msg: &str| println!("[warn] {msg}");
    let mut fail = |msg: &str| {
        failures += 1;
        println!("[fail] {msg}");
    };
    let ok = |msg: &str| println!("[ok]   {msg}");

    ok(&format!("Config: {} (valid)", config.path.display()));
    let backend = match Backend::resolve(config, cli) {
        Ok(b) => b,
        Err(e) => {
            fail(&format!("Backend detection: {e}"));
            return Ok(1);
        }
    };
    ok(&format!(
        "OS / backend: {} / {} ({})",
        crate::backends::detect_os_release(),
        backend.kind.label(),
        backend.program
    ));
    if find_in_path(&backend.program) {
        ok(&format!(
            "Backend binary '{}' is executable",
            backend.program
        ));
    } else {
        warn(&format!(
            "Backend binary '{}' not found in PATH",
            backend.program
        ));
    }

    let shell = Shell::detect(cli.opts.shell.as_deref(), config.shell.as_deref());
    let rcfile = setup::rc_path(config.bashrc.as_deref(), config.bashrc.as_deref(), shell);
    ok(&format!(
        "Shell: {} (rc: {})",
        shell.name(),
        rcfile.display()
    ));
    match fs::read_to_string(&rcfile) {
        Ok(text) if text.contains(setup::BEGIN) => ok("Managed pac block present in rc file"),
        Ok(_) => warn("No managed pac block in rc file (run `pac setup`)"),
        Err(_) => warn("Shell rc file does not exist yet (run `pac setup`)"),
    }
    let completion = config.completion_path_for(shell.completion_ext());
    if completion.is_file() {
        ok(&format!("Completion file: {}", completion.display()));
    } else {
        warn("Completion file missing (run `pac setup`)");
    }

    if backend.kind.needs_root() && cfg!(unix) && !is_root() {
        match find_elevator() {
            Ok(elev) => ok(&format!("Privilege elevation: {elev} available")),
            Err(e) => warn(&e.to_string()),
        }
    }
    if backend.kind.refuses_root() && is_root() {
        warn(&format!("{} refuses to run as root", backend.kind.label()));
    }
    #[cfg(target_os = "linux")]
    if setup::in_sudo_secure_path() == Some(false) && !is_root() {
        warn("pac is outside sudo's secure_path (install to /usr/local/bin or run `sudo pac setup --sudoers`)");
    }
    if let Some(log) = backend.log_path() {
        if Path::new(log).is_file() {
            ok(&format!("History log: {log}"));
        } else {
            warn(&format!("History log missing: {log}"));
        }
    }
    if backend.optional_info_command("x").is_some() {
        ok("Optional dependency prompts: supported");
    } else {
        warn("Optional dependency prompts: unsupported by this backend");
    }

    if failures > 0 {
        println!("[pac] doctor found {failures} problem(s).");
        Ok(1)
    } else {
        println!("[pac] doctor: no blocking problems found.");
        Ok(0)
    }
}

fn backends_os() -> String {
    crate::backends::detect_os_release()
}

fn run_lines(program: &str, args: &[String]) -> Result<Vec<String>, RunnerError> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| RunnerError(format!("cannot run {program}: {e}")))?;
    if !output.status.success() {
        return Err(RunnerError(format!("{program} query failed")));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect())
}

fn run_text(program: &str, args: &[String]) -> Result<String, RunnerError> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| RunnerError(format!("cannot run {program}: {e}")))?;
    if !output.status.success() {
        return Err(RunnerError(format!("{program} query failed")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            total += dir_size(&entry.path());
        } else if meta.is_file() {
            total += meta.len();
        }
    }
    total
}

fn human_size(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn parse_kib(text: &str) -> Option<u64> {
    let mut parts = text.split_whitespace();
    let amount: f64 = parts.next()?.parse().ok()?;
    let unit = parts.next().unwrap_or("KiB").to_ascii_lowercase();
    let factor = match unit.as_str() {
        "b" | "bytes" => 1.0 / 1024.0,
        "k" | "kb" | "kib" => 1.0,
        "m" | "mb" | "mib" => 1024.0,
        "g" | "gb" | "gib" => 1024.0 * 1024.0,
        "t" | "tb" | "tib" => 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    Some((amount * factor).round() as u64)
}

fn parse_package_sizes(kind: BackendKind, text: &str) -> Vec<(String, u64)> {
    let mut sizes = Vec::new();
    match kind {
        BackendKind::Pacman => {
            for stanza in text.split("\n\n") {
                let mut name = None;
                let mut size = None;
                for line in stanza.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        match k.trim() {
                            "Name" => name = Some(v.trim().to_string()),
                            "Installed Size" => size = parse_kib(v.trim()),
                            _ => {}
                        }
                    }
                }
                if let (Some(n), Some(s)) = (name, size) {
                    sizes.push((n, s));
                }
            }
        }
        BackendKind::Apt | BackendKind::Dnf | BackendKind::Zypper => {
            for line in text.lines() {
                let mut parts = line.split_whitespace();
                let (Some(name), Some(raw)) = (parts.next(), parts.next()) else {
                    continue;
                };
                let kib = if kind == BackendKind::Apt {
                    raw.parse::<u64>().unwrap_or(0)
                } else {
                    raw.parse::<u64>().unwrap_or(0) / 1024
                };
                if kib > 0 {
                    sizes.push((name.to_string(), kib));
                }
            }
        }
        _ => {}
    }
    sizes.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    sizes
}

fn query_packages(program: &str, args: &[String]) -> Result<Vec<String>, RunnerError> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| RunnerError(format!("cannot run {program}: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if output.stdout.is_empty() && (stderr.is_empty() || output.status.code() == Some(1)) {
            return Ok(Vec::new());
        }
        return Err(RunnerError(format!("{program} query failed: {stderr}")));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect())
}

fn display_command(program: &str, args: &[String]) -> String {
    let mut parts = vec![display_token(program)];
    parts.extend(args.iter().map(|a| display_token(a)));
    parts.join(" ")
}

fn display_token(s: &str) -> String {
    if s.is_empty()
        || s.chars()
            .any(|c| !(c.is_ascii_alphanumeric() || "-_./:=+@,\\*".contains(c)))
    {
        shell_quote(s)
    } else {
        s.to_string()
    }
}

fn exit_code(code: Option<i32>) -> i32 {
    code.unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_apt_and_rpm_package_sizes() {
        let apt = "bash 1200\nvim 2400\n";
        assert_eq!(
            parse_package_sizes(BackendKind::Apt, apt),
            [("vim".into(), 2400), ("bash".into(), 1200)]
        );
        let rpm = "bash 1228800\nvim 2457600\n";
        assert_eq!(
            parse_package_sizes(BackendKind::Dnf, rpm),
            [("vim".into(), 2400), ("bash".into(), 1200)]
        );
    }

    #[test]
    fn parses_pacman_stanzas() {
        let text = "\
Name            : bash
Installed Size  : 6.40 MiB

Name            : vim
Installed Size  : 2.10 MiB
";
        assert_eq!(
            parse_package_sizes(BackendKind::Pacman, text),
            [("bash".into(), 6554), ("vim".into(), 2150)]
        );
    }

    #[test]
    fn human_sizes_are_readable() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(2048), "2.0 KiB");
        assert_eq!(human_size(5 * 1024 * 1024), "5.0 MiB");
    }

    #[test]
    fn history_type_filters_match_common_log_formats() {
        let cli = Cli::parse(["history", "--install"]).unwrap();
        assert!(history_matches_type("[ALPM] installed vim (9.0)", &cli));
        assert!(!history_matches_type("[ALPM] removed vim (9.0)", &cli));
        let cli = Cli::parse(["history", "--remove"]).unwrap();
        assert!(history_matches_type("[ALPM] removed vim (9.0)", &cli));
        let cli = Cli::parse(["history", "--upgrade"]).unwrap();
        assert!(history_matches_type("Upgrade: firefox (1.0)", &cli));
    }
}
