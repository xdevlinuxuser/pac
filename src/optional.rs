//! Optional dependency discovery (pacman Optional Deps, apt Recommends/Suggests,
//! dnf/zypper Recommends) and interactive selection during `pac install`.

use std::collections::BTreeSet;
use std::io::{self, IsTerminal, Write};
use std::process::Command;

use crate::backends::{Backend, BackendKind};
use crate::cli::Cli;
use crate::config::Config;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionalDep {
    pub name: String,
    pub description: String,
    pub installed: bool,
}

pub fn resolve_mode(cli: &Cli, config: &Config) -> String {
    if let Some(mode) = &cli.opts.optional {
        return mode.clone();
    }
    if cli.opts.yes && config.optional_deps == "ask" {
        // `-y` skips interactive prompts; use --with-optional to include extras.
        return "never".into();
    }
    config.optional_deps.clone()
}

pub fn is_valid_mode(mode: &str) -> bool {
    matches!(mode, "ask" | "never" | "all")
}

/// Collect optional dependencies for `packages`, marking ones already installed.
pub fn collect(backend: &Backend, packages: &[String]) -> Vec<OptionalDep> {
    let Some(_) = backend.optional_info_command("x") else {
        return Vec::new();
    };
    let installed = installed_set(backend);
    let mut found: Vec<OptionalDep> = Vec::new();
    let mut seen = BTreeSet::new();

    for package in packages {
        let Some((prog, args)) = backend.optional_info_command(package) else {
            continue;
        };
        let Ok(output) = Command::new(&prog).args(&args).output() else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        for dep in parse_optional_deps(backend.kind, &text) {
            if seen.insert(dep.name.clone()) {
                let mut dep = dep;
                dep.installed = dep.installed || is_installed(&installed, backend.kind, &dep.name);
                found.push(dep);
            }
        }
    }
    found
}

/// Decide which optional deps to add to an install command.
pub fn select(deps: &[OptionalDep], mode: &str, cli: &Cli) -> Result<Vec<String>, String> {
    let candidates: Vec<&OptionalDep> = deps.iter().filter(|d| !d.installed).collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    match mode {
        "never" => Ok(Vec::new()),
        "all" => {
            let names: Vec<String> = candidates.iter().map(|d| d.name.clone()).collect();
            if !cli.opts.quiet {
                eprintln!("[pac] including {} optional deps", names.len());
            }
            Ok(names)
        }
        "ask" => {
            if cli.opts.dry_run {
                if cli.opts.verbose {
                    eprintln!(
                        "[pac] {} optional deps available (dry-run; use --optional all to preview)",
                        candidates.len()
                    );
                }
                return Ok(Vec::new());
            }
            if !io::stdin().is_terminal() || cli.opts.yes {
                if !cli.opts.yes && !cli.opts.quiet {
                    eprintln!(
                        "[pac] {} optional deps available; run with --with-optional to include them",
                        candidates.len()
                    );
                }
                return Ok(Vec::new());
            }
            prompt(&candidates)
        }
        other => Err(format!(
            "invalid optional_deps mode '{other}' (use ask, never, all)"
        )),
    }
}

fn prompt(deps: &[&OptionalDep]) -> Result<Vec<String>, String> {
    println!("Optional dependencies:");
    for (i, dep) in deps.iter().enumerate() {
        if dep.description.is_empty() {
            println!("  [{}] {}", i + 1, dep.name);
        } else {
            println!("  [{}] {}: {}", i + 1, dep.name, dep.description);
        }
    }
    println!("Select numbers (e.g. 1 3, 2-4), 'a' for all, Enter to skip:");
    io::stdout()
        .flush()
        .map_err(|e| format!("cannot flush stdout: {e}"))?;

    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|e| format!("cannot read selection: {e}"))?;
    let picks = parse_selection(&line, deps.len());
    Ok(picks.into_iter().map(|i| deps[i].name.clone()).collect())
}

/// Parse a selection string into zero-based indices, ignoring invalid tokens.
pub fn parse_selection(input: &str, count: usize) -> Vec<usize> {
    let trimmed = input.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("n")
        || trimmed.eq_ignore_ascii_case("none")
    {
        return Vec::new();
    }
    if trimmed.eq_ignore_ascii_case("a") || trimmed.eq_ignore_ascii_case("all") {
        return (0..count).collect();
    }
    let mut chosen = BTreeSet::new();
    for token in trimmed.split(|c: char| c.is_whitespace() || c == ',') {
        if token.is_empty() {
            continue;
        }
        if let Some((start, end)) = token.split_once('-') {
            if let (Ok(s), Ok(e)) = (start.parse::<usize>(), end.parse::<usize>()) {
                if s >= 1 && s <= e {
                    for n in s..=e.min(count) {
                        chosen.insert(n - 1);
                    }
                }
            }
        } else if let Ok(n) = token.parse::<usize>() {
            if n >= 1 && n <= count {
                chosen.insert(n - 1);
            }
        }
    }
    chosen.into_iter().collect()
}

fn installed_set(backend: &Backend) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    if let Some((prog, args)) = backend.installed_command() {
        if let Ok(output) = Command::new(&prog).args(&args).output() {
            if output.status.success() {
                for line in String::from_utf8_lossy(&output.stdout).lines() {
                    let name = match backend.kind {
                        BackendKind::Xbps => line.split_whitespace().nth(1).unwrap_or(""),
                        _ => line.trim(),
                    };
                    if !name.is_empty() {
                        set.insert(name.to_string());
                    }
                }
            }
        }
    }
    set
}

fn is_installed(set: &BTreeSet<String>, kind: BackendKind, name: &str) -> bool {
    if set.contains(name) {
        return true;
    }
    // xbps-query -l lists "ii pkg-1.2_1"; match the package prefix followed by '-'.
    kind == BackendKind::Xbps && set.iter().any(|p| p.starts_with(&format!("{name}-")))
}

/// Extract values of fields such as "Optional Deps   : ..." including indented
/// continuation lines.
pub(crate) fn collect_field(text: &str, headers: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut collecting = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if collecting {
                // blank lines can separate stanzas (apt-cache show)
                collecting = false;
            }
            continue;
        }
        if let Some(colon) = line.find(':') {
            let left = line[..colon].trim();
            let looks_like_header = !line.starts_with(char::is_whitespace)
                && !left.is_empty()
                && left
                    .chars()
                    .all(|c| c.is_ascii_alphabetic() || " /().-".contains(c));
            if looks_like_header {
                collecting = headers.iter().any(|h| left.eq_ignore_ascii_case(h));
                if collecting {
                    let value = line[colon + 1..].trim();
                    if !value.is_empty() {
                        out.push(value.to_string());
                    }
                }
                continue;
            }
        }
        if collecting && line.starts_with(char::is_whitespace) {
            let value = trimmed;
            if !value.is_empty() {
                out.push(value.to_string());
            }
        } else {
            collecting = false;
        }
    }
    out
}

fn valid_pkg_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_+.".contains(c))
}

/// Split comma/alternative-separated dependency lists into package names.
fn parse_name_list(value: &str, description: &str, out: &mut Vec<OptionalDep>) {
    for group in value.split(',') {
        let first_alt = group.split('|').next().unwrap_or("");
        let name = first_alt
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(|c: char| c == '(' || c == ')');
        if valid_pkg_name(name) {
            out.push(OptionalDep {
                name: name.to_string(),
                description: description.to_string(),
                installed: false,
            });
        }
    }
}

pub fn parse_optional_deps(kind: BackendKind, text: &str) -> Vec<OptionalDep> {
    let mut out = Vec::new();
    match kind {
        BackendKind::Pacman => {
            for value in collect_field(text, &["Optional Deps"]) {
                let (name, desc) = match value.split_once(':') {
                    Some((n, d)) => (n.trim(), d.trim()),
                    None => (value.as_str(), ""),
                };
                if name.eq_ignore_ascii_case("None") || !valid_pkg_name(name) {
                    continue;
                }
                let installed = desc.ends_with("[installed]");
                let desc = desc.trim_end_matches("[installed]").trim().to_string();
                out.push(OptionalDep {
                    name: name.to_string(),
                    description: desc,
                    installed,
                });
            }
        }
        BackendKind::Apt => {
            for header in ["Recommends", "Suggests"] {
                for value in collect_field(text, &[header]) {
                    parse_name_list(&value, header, &mut out);
                }
            }
        }
        BackendKind::Dnf | BackendKind::Zypper => {
            for header in ["Recommends", "Suggested packages", "Suggests"] {
                for value in collect_field(text, &[header]) {
                    parse_name_list(&value, header, &mut out);
                }
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pacman_optional_deps() {
        let text = "\
Name            : firefox
Version         : 145.0-1
Optional Deps   : libxss: X11 Screen Saver extension library [installed]
                  gtk3: GTK+3 library
                  libpulse: PulseAudio library
Required By     : None
";
        let deps = parse_optional_deps(BackendKind::Pacman, text);
        assert_eq!(deps.len(), 3);
        assert_eq!(deps[0].name, "libxss");
        assert!(deps[0].installed);
        assert_eq!(deps[0].description, "X11 Screen Saver extension library");
        assert_eq!(deps[1].name, "gtk3");
        assert!(!deps[1].installed);
    }

    #[test]
    fn parses_apt_recommends_and_suggests() {
        let text = "\
Package: firefox
Recommends: libgtk-3-0 (>= 3.24), libdbus-glib-1-2 (>= 0.102)
Suggests: firefox-esr | chromium, fonts-liberation
Description: Mozilla Firefox
";
        let deps = parse_optional_deps(BackendKind::Apt, text);
        let names: Vec<&str> = deps.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "libgtk-3-0",
                "libdbus-glib-1-2",
                "firefox-esr",
                "fonts-liberation"
            ]
        );
        assert_eq!(deps[0].description, "Recommends");
        assert_eq!(deps[3].description, "Suggests");
    }

    #[test]
    fn parses_dnf_and_zypper_recommends() {
        let dnf = "\
Name : vim
Recommends : git
             gpm
Suggests : ctags
";
        let deps = parse_optional_deps(BackendKind::Dnf, dnf);
        assert_eq!(
            deps.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
            ["git", "gpm", "ctags"]
        );

        let zypper = "\
Information for package vim:
Recommends   : git, curl
Suggested packages : ctags
";
        let deps = parse_optional_deps(BackendKind::Zypper, zypper);
        assert_eq!(
            deps.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
            ["git", "curl", "ctags"]
        );
    }

    #[test]
    fn selection_parsing_handles_numbers_ranges_and_keywords() {
        assert_eq!(parse_selection("", 5), Vec::<usize>::new());
        assert_eq!(parse_selection("none", 5), Vec::<usize>::new());
        assert_eq!(parse_selection("all", 5), vec![0, 1, 2, 3, 4]);
        assert_eq!(parse_selection("1 3 3 99", 5), vec![0, 2]);
        assert_eq!(parse_selection("2-4, 1", 5), vec![0, 1, 2, 3]);
        assert_eq!(parse_selection("a", 0), Vec::<usize>::new());
    }

    #[test]
    fn mode_respects_yes_and_config() {
        let cli = Cli::parse(["install", "vim"]).unwrap();
        let cfg = Config::default_at(std::path::PathBuf::from("/tmp/pac/config.toml"));
        assert_eq!(resolve_mode(&cli, &cfg), "ask");
        let cli_yes = Cli::parse(["install", "-y", "vim"]).unwrap();
        assert_eq!(resolve_mode(&cli_yes, &cfg), "never");
        let cli_all = Cli::parse(["--optional", "all", "install", "vim"]).unwrap();
        assert_eq!(resolve_mode(&cli_all, &cfg), "all");
    }
}
