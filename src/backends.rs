//! Cross-platform package-manager detection and command translation.
//!
//! `pac` speaks one apt/pacman-like vocabulary and translates it into the
//! native commands of the backend found on the current machine.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::cli::{Cli, Options};
use crate::config::Config;

#[derive(Debug)]
pub struct CommandError(pub String);

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    Pacman,
    Apt,
    Dnf,
    Zypper,
    Apk,
    Brew,
    Winget,
    Scoop,
    Choco,
    Flatpak,
    FreeBSDPkg,
    TermuxPkg,
    Xbps,
    Nix,
    Emerge,
    Eopkg,
    Generic,
}

impl BackendKind {
    pub fn label(self) -> &'static str {
        match self {
            BackendKind::Pacman => "pacman",
            BackendKind::Apt => "apt",
            BackendKind::Dnf => "dnf",
            BackendKind::Zypper => "zypper",
            BackendKind::Apk => "apk",
            BackendKind::Brew => "brew",
            BackendKind::Winget => "winget",
            BackendKind::Scoop => "scoop",
            BackendKind::Choco => "choco",
            BackendKind::Flatpak => "flatpak",
            BackendKind::FreeBSDPkg => "pkg (FreeBSD)",
            BackendKind::TermuxPkg => "pkg (Termux)",
            BackendKind::Xbps => "xbps",
            BackendKind::Nix => "nix",
            BackendKind::Emerge => "emerge",
            BackendKind::Eopkg => "eopkg",
            BackendKind::Generic => "generic",
        }
    }

    /// Whether package changes require root/administrator privileges.
    pub fn needs_root(self) -> bool {
        matches!(
            self,
            BackendKind::Pacman
                | BackendKind::Apt
                | BackendKind::Dnf
                | BackendKind::Zypper
                | BackendKind::Apk
                | BackendKind::FreeBSDPkg
                | BackendKind::Xbps
                | BackendKind::Emerge
                | BackendKind::Eopkg
        )
    }

    /// Backends that refuse to be run as root.
    pub fn refuses_root(self) -> bool {
        matches!(self, BackendKind::Brew | BackendKind::Nix)
    }

    pub fn log_path(self) -> Option<&'static str> {
        match self {
            BackendKind::Pacman => Some("/var/log/pacman.log"),
            BackendKind::Apt => Some("/var/log/apt/history.log"),
            BackendKind::Dnf => Some("/var/log/dnf.log"),
            BackendKind::Zypper => Some("/var/log/zypp/history"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Simple,
    Autoremove,
    Count,
}

#[derive(Debug, Clone)]
pub struct PackageCommand {
    pub program: String,
    pub args: Vec<String>,
    /// Auxiliary program used by read-only commands such as `files`/`owns`/`count`.
    pub aux_program: Option<String>,
    pub mutating: bool,
    pub kind: Kind,
    /// `Some((program, args))` when orphans must be queried before removal.
    pub orphan_query: Option<(String, Vec<String>)>,
    /// Targets requested for `install`, used for optional-dependency discovery.
    pub install_targets: Vec<String>,
    pub backend: BackendKind,
}

#[derive(Debug, Clone)]
pub struct Backend {
    pub kind: BackendKind,
    pub program: String,
}

impl Backend {
    pub fn new(kind: BackendKind, program: impl Into<String>) -> Self {
        Self {
            kind,
            program: program.into(),
        }
    }

    pub fn resolve(config: &Config, cli: &Cli) -> Result<Self, CommandError> {
        if let Some(bin) = &cli.opts.backend {
            return Ok(Self::new(kind_from_name(bin), bin.clone()));
        }
        if cli.opts.aur {
            return match config.aur_helper.as_str() {
                "auto" => {
                    for candidate in ["paru", "yay"] {
                        if find_in_path(candidate) {
                            return Ok(Self::new(BackendKind::Pacman, candidate));
                        }
                    }
                    Err(CommandError(
                        "no AUR helper found (install paru or yay, or set aur_helper in config)"
                            .into(),
                    ))
                }
                "none" => Err(CommandError("AUR helper is disabled in config".into())),
                helper => Ok(Self::new(BackendKind::Pacman, helper)),
            };
        }
        // Test / custom-wrapper override.
        if !cli.opts.aur {
            if let Ok(bin) = std::env::var("PAC_PACMAN_BIN") {
                if !bin.is_empty() {
                    return Ok(Self::new(BackendKind::Pacman, bin));
                }
            }
        }
        if config.backend != "auto" {
            return configured_backend(&config.backend);
        }
        auto_detect()
    }

    pub fn log_path(&self) -> Option<&'static str> {
        self.kind.log_path()
    }

    /// Command that prints optional dependency / Recommends metadata for a package.
    pub fn optional_info_command(&self, package: &str) -> Option<(String, Vec<String>)> {
        match self.kind {
            BackendKind::Pacman => Some((self.program.clone(), vec!["-Si".into(), package.into()])),
            BackendKind::Apt => {
                let prog = if find_in_path("apt-cache") {
                    "apt-cache"
                } else {
                    self.program.as_str()
                };
                Some((prog.into(), vec!["show".into(), package.into()]))
            }
            BackendKind::Dnf | BackendKind::Zypper => {
                Some((self.program.clone(), vec!["info".into(), package.into()]))
            }
            _ => None,
        }
    }

    /// Check whether a package exists in the configured repositories.
    /// Returns `None` when this backend cannot answer the query (for example
    /// because the repository query tool is unavailable).
    pub fn package_available(&self, package: &str) -> Option<bool> {
        match self.kind {
            BackendKind::Pacman => query_ok(&self.program, &["-Si", package]),
            BackendKind::Apt => {
                let prog = if find_in_path("apt-cache") {
                    "apt-cache"
                } else {
                    return None;
                };
                query_ok(prog, &["show", package])
            }
            BackendKind::Dnf => {
                if find_in_path("dnf") || self.program == "dnf" || self.program == "yum" {
                    match query_ok(&self.program, &["-q", "repoquery", "--available", package]) {
                        Some(found) => Some(found),
                        None => query_ok(&self.program, &["info", "--available", package]),
                    }
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Command that lists installed package names (used to skip installed optional deps).
    pub fn installed_command(&self) -> Option<(String, Vec<String>)> {
        match self.kind {
            BackendKind::Pacman => Some((self.program.clone(), vec!["-Qq".into()])),
            BackendKind::Apt => Some((
                "dpkg-query".into(),
                vec!["-W".into(), "-f=${Package}\n".into()],
            )),
            BackendKind::Dnf | BackendKind::Zypper => Some(("rpm".into(), vec!["-qa".into()])),
            BackendKind::Apk => Some((self.program.clone(), vec!["info".into()])),
            BackendKind::Xbps => Some(("xbps-query".into(), vec!["-l".into()])),
            _ => None,
        }
    }

    /// Command that prints installed packages with their size in KiB (name, size).
    pub fn package_sizes_command(&self) -> Option<(String, Vec<String>)> {
        match self.kind {
            BackendKind::Pacman => Some((self.program.clone(), vec!["-Qi".into()])),
            BackendKind::Apt => Some((
                "dpkg-query".into(),
                vec!["-W".into(), "-f=${Package} ${Installed-Size}\n".into()],
            )),
            BackendKind::Dnf | BackendKind::Zypper => Some((
                "rpm".into(),
                vec!["-qa".into(), "--qf".into(), "%{NAME} %{SIZE}\n".into()],
            )),
            _ => None,
        }
    }

    /// Command that lists explicitly installed package names.
    pub fn explicit_command(&self) -> Option<(String, Vec<String>)> {
        match self.kind {
            BackendKind::Pacman => Some((self.program.clone(), vec!["-Qqe".into()])),
            BackendKind::Apt => Some(("apt-mark".into(), vec!["showmanual".into()])),
            _ => None,
        }
    }

    /// Command showing reverse dependencies for a package.
    pub fn reverse_deps_command(&self, package: &str) -> Option<(String, Vec<String>)> {
        match self.kind {
            BackendKind::Pacman => Some((self.program.clone(), vec!["-Qi".into(), package.into()])),
            BackendKind::Apt => Some((
                "apt-cache".into(),
                vec!["rdepends".into(), "--installed".into(), package.into()],
            )),
            BackendKind::Dnf | BackendKind::Zypper => Some((
                "rpm".into(),
                vec!["-q".into(), "--whatrequires".into(), package.into()],
            )),
            BackendKind::Xbps => Some(("xbps-query".into(), vec!["-X".into(), package.into()])),
            BackendKind::Brew => Some((
                self.program.clone(),
                vec!["uses".into(), "--installed".into(), package.into()],
            )),
            _ => None,
        }
    }

    /// Known cache directories for `pac stats`.
    pub fn cache_dirs(&self) -> Vec<PathBuf> {
        let home = crate::config::home_dir();
        let mut dirs = Vec::new();
        match self.kind {
            BackendKind::Pacman => dirs.push(PathBuf::from("/var/cache/pacman/pkg")),
            BackendKind::Apt => dirs.push(PathBuf::from("/var/cache/apt/archives")),
            BackendKind::Dnf => dirs.push(PathBuf::from("/var/cache/dnf")),
            BackendKind::Zypper => dirs.push(PathBuf::from("/var/cache/zypp/packages")),
            BackendKind::Apk => dirs.push(PathBuf::from("/var/cache/apk")),
            BackendKind::Brew => dirs.push(home.join("Library/Caches/Homebrew")),
            BackendKind::Xbps => dirs.push(PathBuf::from("/var/cache/xbps")),
            BackendKind::Eopkg => dirs.push(PathBuf::from("/var/cache/eopkg/packages")),
            _ => {}
        }
        dirs
    }

    pub fn translate(
        &self,
        cmd: &str,
        opts: &Options,
        raw_args: &[String],
    ) -> Result<PackageCommand, CommandError> {
        let (mut flags, positionals) = split_args(raw_args);
        if opts.quiet && !matches!(cmd, "list" | "count") {
            flags.insert(0, "-q".into());
        }
        let mut b = Builder::new(self);
        if cmd == "install" {
            b.install_targets = positionals.clone();
        }
        match self.kind {
            BackendKind::Pacman => pacman(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::Apt => apt(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::Dnf => dnf(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::Zypper => zypper(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::Apk => apk(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::Brew => brew(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::Winget => winget(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::Flatpak => flatpak(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::Scoop => scoop(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::Choco => choco(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::FreeBSDPkg => freebsd_pkg(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::TermuxPkg => termux_pkg(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::Xbps => xbps(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::Nix => nix(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::Emerge => emerge(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::Eopkg => eopkg(&mut b, cmd, opts, &flags, &positionals)?,
            BackendKind::Generic => generic(&mut b, cmd, opts, raw_args)?,
        }
        Ok(b.finish())
    }
}

struct Builder {
    program: String,
    args: Vec<String>,
    aux_program: Option<String>,
    mutating: bool,
    kind: Kind,
    orphan_query: Option<(String, Vec<String>)>,
    install_targets: Vec<String>,
    backend: BackendKind,
}

impl Builder {
    fn new(backend: &Backend) -> Self {
        Self {
            program: backend.program.clone(),
            args: Vec::new(),
            aux_program: None,
            mutating: false,
            kind: Kind::Simple,
            orphan_query: None,
            install_targets: Vec::new(),
            backend: backend.kind,
        }
    }

    fn arg(&mut self, s: impl Into<String>) -> &mut Self {
        self.args.push(s.into());
        self
    }

    fn args(&mut self, list: &[&str]) -> &mut Self {
        self.args.extend(list.iter().map(|s| (*s).to_string()));
        self
    }

    fn opt(&mut self, cond: bool, s: impl Into<String>) -> &mut Self {
        if cond {
            self.arg(s);
        }
        self
    }

    fn passthrough(&mut self, flags: &[String], positionals: &[String]) -> &mut Self {
        self.args.extend(flags.iter().cloned());
        self.args.extend(positionals.iter().cloned());
        self
    }

    fn finish(self) -> PackageCommand {
        PackageCommand {
            program: self.program,
            args: self.args,
            aux_program: self.aux_program,
            mutating: self.mutating,
            kind: self.kind,
            orphan_query: self.orphan_query,
            install_targets: self.install_targets,
            backend: self.backend,
        }
    }
}

// ---------------------------------------------------------------------------
// Backend command mappings
// ---------------------------------------------------------------------------

fn pacman(
    b: &mut Builder,
    cmd: &str,
    o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    let yes: &[&str] = if o.yes { &["--noconfirm"] } else { &[] };
    match cmd {
        "install" => {
            require(pos, "install requires at least one package")?;
            b.args(&["-S"])
                .opt(o.needed, "--needed")
                .opt(o.asdeps, "--asdeps")
                .opt(o.asexplicit, "--asexplicit")
                .args(yes)
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one package")?;
            b.arg("-R")
                .opt(o.purge, "-n")
                .opt(o.purge, "-s")
                .args(yes)
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "update" => {
            b.arg(if o.force { "-Syy" } else { "-Sy" })
                .args(yes)
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "upgrade" => {
            b.arg(if o.force { "-Syyu" } else { "-Syu" })
                .args(yes)
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "search" => {
            require(pos, "search requires a query")?;
            b.arg(if o.installed { "-Qs" } else { "-Ss" })
                .passthrough(flags, pos);
        }
        "show" => {
            require(pos, "show requires at least one package")?;
            b.arg(if o.installed { "-Qi" } else { "-Si" })
                .passthrough(flags, pos);
        }
        "list" => {
            let mut f = String::from("-Q");
            if o.explicit {
                f.push('e');
            }
            if o.quiet {
                f.push('q');
            }
            b.arg(f).passthrough(flags, pos);
        }
        "clean" => {
            b.arg(if o.force || o.all { "-Scc" } else { "-Sc" })
                .args(yes)
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "autoremove" => {
            b.arg("-Rns").args(yes).passthrough(flags, pos);
            b.mutating = true;
            b.kind = Kind::Autoremove;
            b.orphan_query = Some((b.program.clone(), vec!["-Qtdq".into()]));
        }
        "files" => {
            require(pos, "files requires a package name")?;
            b.arg("-Ql").passthrough(flags, pos);
        }
        "owns" => {
            require(pos, "owns requires a path")?;
            b.arg("-Qo").passthrough(flags, pos);
        }
        "check" => {
            b.arg("-Qkk").passthrough(flags, pos);
        }
        "count" => {
            b.arg("-Q");
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn apt(
    b: &mut Builder,
    cmd: &str,
    o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    let y: &[&str] = if o.yes { &["-y"] } else { &[] };
    match cmd {
        "install" => {
            require(pos, "install requires at least one package")?;
            b.args(y).arg("install").passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one package")?;
            b.args(y)
                .arg(if o.purge { "purge" } else { "remove" })
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "update" => {
            // apt update also accepts -y for non-interactive release changes.
            b.args(y).arg("update").passthrough(flags, pos);
            b.mutating = true;
        }
        "upgrade" => {
            b.args(y)
                .arg(if o.force { "full-upgrade" } else { "upgrade" })
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "search" => {
            require(pos, "search requires a query")?;
            if o.installed {
                b.arg("list").arg("--installed").passthrough(flags, pos);
            } else {
                b.arg("search").passthrough(flags, pos);
            }
        }
        "show" => {
            require(pos, "show requires at least one package")?;
            b.arg("show").passthrough(flags, pos);
        }
        "list" => {
            b.args(&["list", "--installed"]).passthrough(flags, pos);
        }
        "clean" => {
            b.arg(if o.force || o.all {
                "clean"
            } else {
                "autoclean"
            })
            .passthrough(flags, pos);
            b.mutating = true;
        }
        "autoremove" => {
            b.args(y).arg("autoremove").passthrough(flags, pos);
            b.mutating = true;
        }
        "files" => {
            require(pos, "files requires a package name")?;
            b.aux_program = Some("dpkg".into());
            b.arg("-L").passthrough(flags, pos);
        }
        "owns" => {
            require(pos, "owns requires a path")?;
            b.aux_program = Some("dpkg".into());
            b.arg("-S").passthrough(flags, pos);
        }
        "check" => {
            b.aux_program = Some("dpkg".into());
            b.arg("-V").passthrough(flags, pos);
        }
        "count" => {
            b.aux_program = Some("dpkg-query".into());
            b.args(&["-W", "-f=${Package}\n"]);
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn dnf(
    b: &mut Builder,
    cmd: &str,
    o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    let y: &[&str] = if o.yes { &["-y"] } else { &[] };
    match cmd {
        "install" => {
            require(pos, "install requires at least one package")?;
            b.args(y).arg("install").passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one package")?;
            b.args(y).arg("remove").passthrough(flags, pos);
            b.mutating = true;
        }
        "update" => {
            b.arg("makecache").passthrough(flags, pos);
            b.mutating = true;
        }
        "upgrade" => {
            b.args(y).arg("upgrade").passthrough(flags, pos);
            b.mutating = true;
        }
        "search" => {
            require(pos, "search requires a query")?;
            b.arg("search").passthrough(flags, pos);
        }
        "show" => {
            require(pos, "show requires at least one package")?;
            b.arg("info").passthrough(flags, pos);
        }
        "list" => {
            b.args(&["list", "installed"]).passthrough(flags, pos);
        }
        "clean" => {
            b.args(&["clean", if o.force || o.all { "all" } else { "packages" }])
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "autoremove" => {
            b.args(y).arg("autoremove").passthrough(flags, pos);
            b.mutating = true;
        }
        "files" => {
            require(pos, "files requires a package name")?;
            b.aux_program = Some("rpm".into());
            b.arg("-ql").passthrough(flags, pos);
        }
        "owns" => {
            require(pos, "owns requires a path")?;
            b.aux_program = Some("rpm".into());
            b.arg("-qf").passthrough(flags, pos);
        }
        "check" => {
            b.aux_program = Some("rpm".into());
            b.arg("-V").passthrough(flags, pos);
        }
        "count" => {
            b.aux_program = Some("rpm".into());
            b.arg("-qa");
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn zypper(
    b: &mut Builder,
    cmd: &str,
    o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    let y: &[&str] = if o.yes { &["-y"] } else { &[] };
    match cmd {
        "install" => {
            require(pos, "install requires at least one package")?;
            b.args(y).arg("install").passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one package")?;
            b.args(y).arg("remove").passthrough(flags, pos);
            b.mutating = true;
        }
        "update" => {
            b.arg("refresh").passthrough(flags, pos);
            b.mutating = true;
        }
        "upgrade" => {
            b.args(y)
                .arg(if o.force { "dist-upgrade" } else { "update" })
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "search" => {
            require(pos, "search requires a query")?;
            b.arg("search").passthrough(flags, pos);
        }
        "show" => {
            require(pos, "show requires at least one package")?;
            b.arg("info").passthrough(flags, pos);
        }
        "list" => {
            b.args(&["search", "--installed-only"])
                .passthrough(flags, pos);
        }
        "clean" => {
            b.arg("clean-cache").passthrough(flags, pos);
            b.mutating = true;
        }
        "autoremove" => {
            b.args(y).arg("autoremove").passthrough(flags, pos);
            b.mutating = true;
        }
        "files" => {
            require(pos, "files requires a package name")?;
            b.aux_program = Some("rpm".into());
            b.arg("-ql").passthrough(flags, pos);
        }
        "owns" => {
            require(pos, "owns requires a path")?;
            b.aux_program = Some("rpm".into());
            b.arg("-qf").passthrough(flags, pos);
        }
        "check" => {
            b.aux_program = Some("rpm".into());
            b.arg("-V").passthrough(flags, pos);
        }
        "count" => {
            b.aux_program = Some("rpm".into());
            b.arg("-qa");
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn apk(
    b: &mut Builder,
    cmd: &str,
    o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    match cmd {
        "install" => {
            require(pos, "install requires at least one package")?;
            b.arg("add").passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one package")?;
            b.arg("del").passthrough(flags, pos);
            b.mutating = true;
        }
        "update" => {
            b.arg("update").passthrough(flags, pos);
            b.mutating = true;
        }
        "upgrade" => {
            b.arg("upgrade").passthrough(flags, pos);
            b.mutating = true;
        }
        "search" => {
            require(pos, "search requires a query")?;
            b.arg(if o.installed { "info" } else { "search" })
                .passthrough(flags, pos);
        }
        "show" => {
            require(pos, "show requires at least one package")?;
            b.arg("info").passthrough(flags, pos);
        }
        "list" => {
            b.arg("info").passthrough(flags, pos);
        }
        "clean" => {
            b.args(&["cache", "clean"]).passthrough(flags, pos);
            b.mutating = true;
        }
        "autoremove" => {
            return Err(CommandError(
                "autoremove is not supported by apk (Alpine removes unused deps with `apk del --purge`)"
                    .into(),
            ))
        }
        "files" => {
            require(pos, "files requires a package name")?;
            b.args(&["info", "-L"]).passthrough(flags, pos);
        }
        "owns" => {
            require(pos, "owns requires a path")?;
            b.args(&["info", "-W"]).passthrough(flags, pos);
        }
        "check" => {
            b.arg("audit").passthrough(flags, pos);
        }
        "count" => {
            b.arg("info");
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn brew(
    b: &mut Builder,
    cmd: &str,
    _o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    match cmd {
        "install" => {
            require(pos, "install requires at least one formula/cask")?;
            b.arg("install").passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one formula/cask")?;
            b.arg("uninstall").passthrough(flags, pos);
            b.mutating = true;
        }
        "update" => {
            b.arg("update").passthrough(flags, pos);
            b.mutating = true;
        }
        "upgrade" => {
            b.arg("upgrade").passthrough(flags, pos);
            b.mutating = true;
        }
        "search" => {
            require(pos, "search requires a query")?;
            b.arg("search").passthrough(flags, pos);
        }
        "show" => {
            require(pos, "show requires at least one formula/cask")?;
            b.arg("info").passthrough(flags, pos);
        }
        "list" => {
            b.arg("list").passthrough(flags, pos);
        }
        "clean" => {
            b.arg("cleanup").passthrough(flags, pos);
            b.mutating = true;
        }
        "autoremove" => {
            b.arg("autoremove").passthrough(flags, pos);
            b.mutating = true;
        }
        "files" => {
            require(pos, "files requires a formula name")?;
            b.arg("list").passthrough(flags, pos);
        }
        "owns" => unsupported("brew", "owns")?,
        "check" => unsupported("brew", "check")?,
        "count" => {
            b.args(&["list", "--formula"]);
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn winget(
    b: &mut Builder,
    cmd: &str,
    o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    match cmd {
        "install" => {
            require(pos, "install requires at least one package")?;
            b.arg("install")
                .args(&["--accept-package-agreements", "--accept-source-agreements"])
                .opt(o.yes, "--silent")
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one package")?;
            b.arg("uninstall")
                .opt(o.yes, "--silent")
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "update" => {
            b.args(&["source", "update"]).passthrough(flags, pos);
            b.mutating = true;
        }
        "upgrade" => {
            b.arg("upgrade")
                .opt(pos.is_empty(), "--all")
                .args(&["--accept-package-agreements", "--accept-source-agreements"])
                .opt(o.yes, "--silent")
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "search" => {
            require(pos, "search requires a query")?;
            b.arg("search").passthrough(flags, pos);
        }
        "show" => {
            require(pos, "show requires at least one package")?;
            b.arg("show").passthrough(flags, pos);
        }
        "list" => {
            b.arg("list").passthrough(flags, pos);
        }
        "clean" | "autoremove" | "files" | "owns" | "check" => unsupported("winget", cmd)?,
        "count" => {
            b.arg("list");
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn flatpak(
    b: &mut Builder,
    cmd: &str,
    o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    match cmd {
        "install" => {
            require(pos, "install requires at least one app")?;
            b.arg("install")
                .opt(o.yes, "--assumeyes")
                .args(&["--noninteractive"])
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one app")?;
            b.arg("uninstall")
                .opt(o.yes, "--assumeyes")
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "update" => {
            b.arg("update").passthrough(flags, pos);
            b.mutating = true;
        }
        "upgrade" => {
            b.arg("update").passthrough(flags, pos);
            b.mutating = true;
        }
        "search" => {
            require(pos, "search requires a query")?;
            b.arg("search").passthrough(flags, pos);
        }
        "show" => {
            require(pos, "show requires at least one app")?;
            b.arg("info").passthrough(flags, pos);
        }
        "list" => {
            b.args(&["list"]).passthrough(flags, pos);
        }
        "clean" => {
            b.arg("repair")
                .opt(o.force || o.all, "--all")
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "autoremove" => {
            b.arg("uninstall")
                .args(&["--unused"])
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "files" | "owns" | "check" => unsupported("flatpak", cmd)?,
        "count" => {
            b.args(&["list", "--app"]);
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn scoop(
    b: &mut Builder,
    cmd: &str,
    o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    match cmd {
        "install" => {
            require(pos, "install requires at least one package")?;
            b.arg("install").passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one package")?;
            b.arg("uninstall")
                .opt(o.purge, "--purge")
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "update" => {
            b.arg("update").passthrough(flags, pos);
            b.mutating = true;
        }
        "upgrade" => {
            if pos.is_empty() {
                b.arg("update").arg("*").passthrough(flags, pos);
            } else {
                b.arg("update").passthrough(flags, pos);
            }
            b.mutating = true;
        }
        "search" => {
            require(pos, "search requires a query")?;
            b.arg("search").passthrough(flags, pos);
        }
        "show" => {
            require(pos, "show requires at least one package")?;
            b.arg("info").passthrough(flags, pos);
        }
        "list" => {
            b.arg("list").passthrough(flags, pos);
        }
        "clean" => {
            b.args(&["cache", "clear"])
                .opt(o.force || o.all, "--all")
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "autoremove" | "files" | "owns" | "check" => unsupported("scoop", cmd)?,
        "count" => {
            b.arg("list");
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn choco(
    b: &mut Builder,
    cmd: &str,
    o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    let y: &[&str] = if o.yes { &["-y"] } else { &[] };
    match cmd {
        "install" => {
            require(pos, "install requires at least one package")?;
            b.args(y).arg("install").passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one package")?;
            b.args(y).arg("uninstall").passthrough(flags, pos);
            b.mutating = true;
        }
        "update" | "upgrade" => {
            b.args(y).arg("upgrade").passthrough(flags, pos);
            b.mutating = true;
        }
        "search" => {
            require(pos, "search requires a query")?;
            b.arg("search").passthrough(flags, pos);
        }
        "show" => {
            require(pos, "show requires at least one package")?;
            b.arg("info").passthrough(flags, pos);
        }
        "list" => {
            b.args(&["list", "--local-only"]).passthrough(flags, pos);
        }
        "clean" | "autoremove" | "files" | "owns" | "check" => unsupported("choco", cmd)?,
        "count" => {
            b.args(&["list", "--local-only"]);
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn freebsd_pkg(
    b: &mut Builder,
    cmd: &str,
    o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    let y: &[&str] = if o.yes { &["-y"] } else { &[] };
    match cmd {
        "install" => {
            require(pos, "install requires at least one package")?;
            b.args(y).arg("install").passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one package")?;
            b.args(y)
                .arg("delete")
                .opt(o.purge, "--purge")
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "update" => {
            b.arg("update").passthrough(flags, pos);
            b.mutating = true;
        }
        "upgrade" => {
            b.args(y).arg("upgrade").passthrough(flags, pos);
            b.mutating = true;
        }
        "search" => {
            require(pos, "search requires a query")?;
            b.arg("search").passthrough(flags, pos);
        }
        "show" | "list" => {
            b.arg("info").passthrough(flags, pos);
        }
        "clean" => {
            b.arg("clean")
                .opt(o.force || o.all, "-a")
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "autoremove" => {
            b.args(y).arg("autoremove").passthrough(flags, pos);
            b.mutating = true;
        }
        "files" => {
            require(pos, "files requires a package name")?;
            b.args(&["info", "-L"]).passthrough(flags, pos);
        }
        "owns" => {
            require(pos, "owns requires a path")?;
            b.arg("which").passthrough(flags, pos);
        }
        "check" => {
            b.args(&["check", "-s"]).passthrough(flags, pos);
        }
        "count" => {
            b.arg("info");
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn termux_pkg(
    b: &mut Builder,
    cmd: &str,
    o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    // Termux `pkg` is an apt wrapper; no root required.
    let mut apt_builder = Builder {
        program: b.program.clone(),
        args: Vec::new(),
        aux_program: None,
        mutating: false,
        kind: Kind::Simple,
        orphan_query: None,
        install_targets: b.install_targets.clone(),
        backend: b.backend,
    };
    apt(&mut apt_builder, cmd, o, flags, pos)?;
    // `pkg` delegates to apt but doesn't expose dpkg-style queries itself.
    if matches!(cmd, "files" | "owns" | "check" | "count") {
        if let Some(aux) = apt_builder.aux_program.as_deref() {
            return Err(CommandError(format!(
                "{cmd} via {aux} is not available through Termux pkg; call {aux} directly"
            )));
        }
    }
    *b = apt_builder;
    Ok(())
}

fn xbps(
    b: &mut Builder,
    cmd: &str,
    o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    let y: &[&str] = if o.yes { &["-y"] } else { &[] };
    match cmd {
        "install" => {
            require(pos, "install requires at least one package")?;
            b.args(&["-S"])
                .opt(o.force, "-y")
                .args(y)
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one package")?;
            b.aux_program = Some("xbps-remove".into());
            b.args(y).opt(o.purge, "-R").passthrough(flags, pos);
            b.mutating = true;
        }
        "update" => {
            b.arg("-S").passthrough(flags, pos);
            b.mutating = true;
        }
        "upgrade" => {
            b.args(&["-S", "-u"]).args(y).passthrough(flags, pos);
            b.mutating = true;
        }
        "search" => {
            require(pos, "search requires a query")?;
            b.aux_program = Some("xbps-query".into());
            b.args(&["-Rs"]).passthrough(flags, pos);
        }
        "show" => {
            require(pos, "show requires at least one package")?;
            b.aux_program = Some("xbps-query".into());
            b.arg("-R").passthrough(flags, pos);
        }
        "list" => {
            b.aux_program = Some("xbps-query".into());
            b.arg("-l").passthrough(flags, pos);
        }
        "clean" => {
            b.aux_program = Some("xbps-remove".into());
            b.arg("-O").passthrough(flags, pos);
            b.mutating = true;
        }
        "autoremove" => {
            b.aux_program = Some("xbps-remove".into());
            b.arg("-o").args(y).passthrough(flags, pos);
            b.mutating = true;
        }
        "files" => {
            require(pos, "files requires a package name")?;
            b.aux_program = Some("xbps-query".into());
            b.arg("-f").passthrough(flags, pos);
        }
        "owns" => {
            require(pos, "owns requires a path")?;
            b.aux_program = Some("xbps-query".into());
            b.arg("-o").passthrough(flags, pos);
        }
        "check" => {
            b.aux_program = Some("xbps-pkgdb".into());
            b.arg("-a").passthrough(flags, pos);
        }
        "count" => {
            b.aux_program = Some("xbps-query".into());
            b.arg("-l");
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn nix(
    b: &mut Builder,
    cmd: &str,
    o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    match cmd {
        "install" => {
            require(pos, "install requires at least one package")?;
            b.args(&["profile", "install"]).passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one package")?;
            b.args(&["profile", "remove"]).passthrough(flags, pos);
            b.mutating = true;
        }
        "update" => {
            b.args(&["channel", "--update"]).passthrough(flags, pos);
            b.mutating = true;
        }
        "upgrade" => {
            b.args(&["profile", "upgrade"])
                .opt(pos.is_empty(), "--all")
                .passthrough(flags, pos);
            b.mutating = true;
        }
        "search" => {
            require(pos, "search requires a query")?;
            b.args(&["search", "nixpkgs"]).passthrough(flags, pos);
        }
        "show" => {
            require(pos, "show requires at least one package")?;
            b.args(&["search", "nixpkgs"]).passthrough(flags, pos);
        }
        "list" => {
            b.args(&["profile", "list"]).passthrough(flags, pos);
        }
        "clean" | "autoremove" => {
            b.aux_program = Some("nix-collect-garbage".into());
            b.opt(o.force || o.all, "-d").passthrough(flags, pos);
            b.mutating = true;
        }
        "files" | "owns" | "check" => unsupported("nix", cmd)?,
        "count" => {
            b.args(&["profile", "list"]);
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn emerge(
    b: &mut Builder,
    cmd: &str,
    _o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    match cmd {
        "install" => {
            require(pos, "install requires at least one package")?;
            b.passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one package")?;
            b.arg("--unmerge").passthrough(flags, pos);
            b.mutating = true;
        }
        "update" => {
            b.arg("--sync").passthrough(flags, pos);
            b.mutating = true;
        }
        "upgrade" => {
            b.args(&["-uDN", "@world"]).passthrough(flags, pos);
            b.mutating = true;
        }
        "search" | "show" => {
            require(pos, "search requires a query")?;
            b.arg("--search").passthrough(flags, pos);
        }
        "list" => {
            b.aux_program = Some("qlist".into());
            b.arg("-I").passthrough(flags, pos);
        }
        "clean" => {
            b.aux_program = Some("eclean-dist".into());
            b.mutating = true;
        }
        "autoremove" => {
            b.arg("--depclean").passthrough(flags, pos);
            b.mutating = true;
        }
        "files" => {
            require(pos, "files requires a package name")?;
            b.aux_program = Some("qlist".into());
            b.passthrough(flags, pos);
        }
        "owns" => {
            require(pos, "owns requires a path")?;
            b.aux_program = Some("qfile".into());
            b.passthrough(flags, pos);
        }
        "check" => unsupported("emerge", "check")?,
        "count" => {
            b.aux_program = Some("qlist".into());
            b.arg("-I");
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn eopkg(
    b: &mut Builder,
    cmd: &str,
    _o: &Options,
    flags: &[String],
    pos: &[String],
) -> Result<(), CommandError> {
    match cmd {
        "install" => {
            require(pos, "install requires at least one package")?;
            b.arg("install").passthrough(flags, pos);
            b.mutating = true;
        }
        "remove" => {
            require(pos, "remove requires at least one package")?;
            b.arg("remove").passthrough(flags, pos);
            b.mutating = true;
        }
        "update" => {
            b.arg("update-repo").passthrough(flags, pos);
            b.mutating = true;
        }
        "upgrade" => {
            b.arg("upgrade").passthrough(flags, pos);
            b.mutating = true;
        }
        "search" => {
            require(pos, "search requires a query")?;
            b.arg("search").passthrough(flags, pos);
        }
        "show" => {
            require(pos, "show requires at least one package")?;
            b.arg("info").passthrough(flags, pos);
        }
        "list" => {
            b.args(&["list", "--installed"]).passthrough(flags, pos);
        }
        "clean" => {
            b.arg("clean").passthrough(flags, pos);
            b.mutating = true;
        }
        "autoremove" => {
            b.arg("remove-orphans").passthrough(flags, pos);
            b.mutating = true;
        }
        "files" => {
            require(pos, "files requires a package name")?;
            b.args(&["info", "-f"]).passthrough(flags, pos);
        }
        "owns" | "check" => unsupported("eopkg", cmd)?,
        "count" => {
            b.args(&["list", "--installed"]);
            b.kind = Kind::Count;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn generic(
    b: &mut Builder,
    _cmd: &str,
    _o: &Options,
    raw_args: &[String],
) -> Result<(), CommandError> {
    b.args.extend(raw_args.iter().cloned());
    Ok(())
}

fn unsupported(backend: &str, cmd: &str) -> Result<(), CommandError> {
    Err(CommandError(format!(
        "'{cmd}' is not supported by {backend} (use --backend <bin> to call another tool)"
    )))
}

fn require(pos: &[String], message: &str) -> Result<(), CommandError> {
    if pos.is_empty() {
        Err(CommandError(message.into()))
    } else {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Detection helpers
// ---------------------------------------------------------------------------

pub fn kind_from_name(name: &str) -> BackendKind {
    let base = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name)
        .to_ascii_lowercase();
    match base.as_str() {
        "pacman" | "yay" | "paru" | "trizen" | "pikaur" => BackendKind::Pacman,
        "apt" | "apt-get" | "aptitude" => BackendKind::Apt,
        "dnf" | "yum" => BackendKind::Dnf,
        "zypper" => BackendKind::Zypper,
        "apk" => BackendKind::Apk,
        "brew" => BackendKind::Brew,
        "winget" => BackendKind::Winget,
        "scoop" => BackendKind::Scoop,
        "choco" | "chocolatey" => BackendKind::Choco,
        "flatpak" | "flatpak-builder" => BackendKind::Flatpak,
        "pkg" => {
            if is_termux() {
                BackendKind::TermuxPkg
            } else {
                BackendKind::FreeBSDPkg
            }
        }
        "xbps-install" | "xbps-remove" | "xbps-query" => BackendKind::Xbps,
        "nix" | "nix-env" => BackendKind::Nix,
        "emerge" => BackendKind::Emerge,
        "eopkg" => BackendKind::Eopkg,
        _ => BackendKind::Generic,
    }
}

fn configured_backend(requested: &str) -> Result<Backend, CommandError> {
    let aliases: &[(&str, BackendKind, &str)] = &[
        ("auto", BackendKind::Pacman, ""),
        ("arch", BackendKind::Pacman, "pacman"),
        ("debian", BackendKind::Apt, "apt-get"),
        ("ubuntu", BackendKind::Apt, "apt-get"),
        ("fedora", BackendKind::Dnf, "dnf"),
        ("rhel", BackendKind::Dnf, "dnf"),
        ("suse", BackendKind::Zypper, "zypper"),
        ("opensuse", BackendKind::Zypper, "zypper"),
        ("alpine", BackendKind::Apk, "apk"),
        ("macos", BackendKind::Brew, "brew"),
        ("homebrew", BackendKind::Brew, "brew"),
        ("windows", BackendKind::Winget, "winget"),
        ("freebsd", BackendKind::FreeBSDPkg, "pkg"),
        ("void", BackendKind::Xbps, "xbps-install"),
        ("nixos", BackendKind::Nix, "nix"),
        ("gentoo", BackendKind::Emerge, "emerge"),
        ("solus", BackendKind::Eopkg, "eopkg"),
        ("flatpak", BackendKind::Flatpak, "flatpak"),
    ];
    if let Some((_, kind, program)) = aliases.iter().find(|(name, _, _)| *name == requested) {
        if program.is_empty() {
            return auto_detect();
        }
        return Ok(Backend::new(*kind, *program));
    }
    let kind = kind_from_name(requested);
    Ok(Backend::new(kind, requested))
}

pub fn aur_helper_available() -> Option<String> {
    for candidate in ["paru", "yay"] {
        if find_in_path(candidate) {
            return Some(candidate.to_string());
        }
    }
    None
}

pub fn detect_os_release() -> String {
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = fs::read_to_string("/etc/os-release") {
            for line in text.lines() {
                if let Some(value) = line.strip_prefix("ID=") {
                    return value.trim().trim_matches('"').to_ascii_lowercase();
                }
            }
        }
    }
    std::env::consts::OS.to_string()
}

pub fn is_termux() -> bool {
    std::env::var_os("TERMUX_VERSION").is_some() || Path::new("/data/data/com.termux").exists()
}

fn auto_detect() -> Result<Backend, CommandError> {
    let mut candidates: Vec<(&str, BackendKind)> = Vec::new();
    if is_termux() {
        candidates.push(("pkg", BackendKind::TermuxPkg));
    } else if cfg!(target_os = "macos") {
        candidates.extend([("brew", BackendKind::Brew), ("port", BackendKind::Generic)]);
    } else if cfg!(windows) {
        candidates.extend([
            ("winget", BackendKind::Winget),
            ("scoop", BackendKind::Scoop),
            ("choco", BackendKind::Choco),
            ("flatpak", BackendKind::Flatpak),
        ]);
    } else if cfg!(target_os = "freebsd") {
        candidates.push(("pkg", BackendKind::FreeBSDPkg));
    } else if cfg!(target_os = "linux") {
        let os = detect_os_release();
        let release = fs::read_to_string("/etc/os-release").unwrap_or_default();
        let mut ids = vec![os];
        for line in release.lines() {
            if let Some(like_line) = line.strip_prefix("ID_LIKE=") {
                ids.extend(
                    like_line
                        .trim()
                        .trim_matches('"')
                        .split_whitespace()
                        .map(str::to_ascii_lowercase),
                );
            }
        }
        for id in ids {
            match id.as_str() {
                "arch" | "manjaro" | "endeavouros" | "cachyos" | "garuda" => {
                    candidates.push(("pacman", BackendKind::Pacman))
                }
                "debian" | "ubuntu" | "linuxmint" | "pop" | "kali" | "raspbian" | "neon"
                | "elementary" | "zorin" => {
                    candidates.extend([("apt-get", BackendKind::Apt), ("apt", BackendKind::Apt)])
                }
                "fedora" | "rhel" | "centos" | "rocky" | "almalinux" | "ol" | "nobara" => {
                    candidates.extend([("dnf", BackendKind::Dnf), ("yum", BackendKind::Dnf)])
                }
                "opensuse" | "opensuse-leap" | "opensuse-tumbleweed" | "sles" | "suse" => {
                    candidates.push(("zypper", BackendKind::Zypper))
                }
                "alpine" => candidates.push(("apk", BackendKind::Apk)),
                "void" => candidates.push(("xbps-install", BackendKind::Xbps)),
                "nixos" => candidates.push(("nix", BackendKind::Nix)),
                "gentoo" => candidates.push(("emerge", BackendKind::Emerge)),
                "solus" => candidates.push(("eopkg", BackendKind::Eopkg)),
                _ => {}
            }
        }
        // Generic PATH fallback for derivatives and unusual distros.
        candidates.extend([
            ("pacman", BackendKind::Pacman),
            ("apt-get", BackendKind::Apt),
            ("apt", BackendKind::Apt),
            ("dnf", BackendKind::Dnf),
            ("zypper", BackendKind::Zypper),
            ("apk", BackendKind::Apk),
            ("xbps-install", BackendKind::Xbps),
            ("nix", BackendKind::Nix),
            ("emerge", BackendKind::Emerge),
            ("eopkg", BackendKind::Eopkg),
            ("brew", BackendKind::Brew),
            ("flatpak", BackendKind::Flatpak),
            ("pkg", BackendKind::FreeBSDPkg),
            ("winget", BackendKind::Winget),
            ("scoop", BackendKind::Scoop),
            ("choco", BackendKind::Choco),
            ("flatpak", BackendKind::Flatpak),
        ]);
    }

    for (program, kind) in candidates {
        if find_in_path(program) {
            return Ok(Backend::new(kind, program));
        }
    }
    Err(CommandError(format!(
        "cannot detect a package manager on {} ({}); set backend in config or pass --backend <bin>",
        std::env::consts::OS,
        detect_os_release()
    )))
}

fn query_ok(program: &str, args: &[&str]) -> Option<bool> {
    if !find_in_path(program) {
        return None;
    }
    Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()
        .map(|s| s.success())
}

pub fn find_in_path(program: &str) -> bool {
    if program.contains('/') || program.contains('\\') {
        return Path::new(program).is_file();
    }
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
        .unwrap_or(false)
}

/// Order arguments so options come before package targets, keeping flag/value
/// pairs together.
pub fn split_args(args: &[String]) -> (Vec<String>, Vec<String>) {
    const VALUE_FLAGS: &[&str] = &[
        "--overwrite",
        "--ignore",
        "--ignoregroup",
        "--cachedir",
        "--dbpath",
        "--gpgdir",
        "--hookdir",
        "--logfile",
        "--root",
        "--sysroot",
        "--config",
        "--color",
        "--ask",
        "-b",
        "-c",
        "-C",
        "-g",
        "-r",
    ];
    let mut flags = Vec::new();
    let mut positionals = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg.starts_with('-') && arg != "-" {
            flags.push(arg.clone());
            if VALUE_FLAGS.contains(&arg.as_str()) && i + 1 < args.len() {
                i += 1;
                flags.push(args[i].clone());
            }
        } else {
            positionals.push(arg.clone());
        }
        i += 1;
    }
    (flags, positionals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use crate::config::Config;
    use std::path::PathBuf;

    fn opts() -> Options {
        Options::default()
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    fn translate(kind: BackendKind, cmd: &str, o: &Options, raw: &[&str]) -> PackageCommand {
        Backend::new(kind, "bm")
            .translate(cmd, o, &args(raw))
            .unwrap()
    }

    #[test]
    fn each_backend_install_and_remove() {
        type Case = (
            BackendKind,
            &'static str,
            &'static [&'static str],
            &'static str,
            &'static [&'static str],
        );
        let cases: &[Case] = &[
            (
                BackendKind::Pacman,
                "install",
                &["vim"],
                "-S --noconfirm",
                &["-S", "--noconfirm", "vim"],
            ),
            (
                BackendKind::Apt,
                "install",
                &["vim"],
                "-y install",
                &["-y", "install", "vim"],
            ),
            (
                BackendKind::Dnf,
                "install",
                &["vim"],
                "-y install",
                &["-y", "install", "vim"],
            ),
            (
                BackendKind::Zypper,
                "install",
                &["vim"],
                "-y install",
                &["-y", "install", "vim"],
            ),
            (
                BackendKind::Apk,
                "install",
                &["vim"],
                "add",
                &["add", "vim"],
            ),
            (
                BackendKind::Brew,
                "install",
                &["vim"],
                "install",
                &["install", "vim"],
            ),
            (
                BackendKind::Winget,
                "install",
                &["vim"],
                "install",
                &[
                    "install",
                    "--accept-package-agreements",
                    "--accept-source-agreements",
                    "--silent",
                    "vim",
                ],
            ),
            (
                BackendKind::Scoop,
                "install",
                &["vim"],
                "install",
                &["install", "vim"],
            ),
            (
                BackendKind::Choco,
                "install",
                &["vim"],
                "-y install",
                &["-y", "install", "vim"],
            ),
            (
                BackendKind::FreeBSDPkg,
                "install",
                &["vim"],
                "-y install",
                &["-y", "install", "vim"],
            ),
            (
                BackendKind::Xbps,
                "install",
                &["vim"],
                "-S -y",
                &["-S", "-y", "vim"],
            ),
            (
                BackendKind::Nix,
                "install",
                &["vim"],
                "profile install",
                &["profile", "install", "vim"],
            ),
            (BackendKind::Emerge, "install", &["vim"], "", &["vim"]),
            (
                BackendKind::Flatpak,
                "install",
                &["org.mozilla.firefox"],
                "--assumeyes --noninteractive",
                &[
                    "install",
                    "--assumeyes",
                    "--noninteractive",
                    "org.mozilla.firefox",
                ],
            ),
            (
                BackendKind::Flatpak,
                "remove",
                &["org.mozilla.firefox"],
                "--assumeyes",
                &["uninstall", "--assumeyes", "org.mozilla.firefox"],
            ),
        ];
        for (kind, cmd, raw, _label, expected) in cases {
            let mut o = opts();
            o.yes = true;
            let result = translate(*kind, cmd, &o, raw);
            assert_eq!(result.args, *expected, "{kind:?} {cmd}");
            assert!(result.mutating, "{kind:?} {cmd}");
        }
    }

    #[test]
    fn root_and_log_expectations() {
        assert!(BackendKind::Pacman.needs_root());
        assert!(BackendKind::Apt.needs_root());
        assert!(!BackendKind::Brew.needs_root());
        assert!(BackendKind::Brew.refuses_root());
        assert!(!BackendKind::Winget.needs_root());
        assert_eq!(BackendKind::Pacman.log_path(), Some("/var/log/pacman.log"));
        assert_eq!(
            BackendKind::Apt.log_path(),
            Some("/var/log/apt/history.log")
        );
        assert_eq!(BackendKind::Brew.log_path(), None);
    }

    #[test]
    fn apt_aux_programs_and_autoremove() {
        let cmd = translate(BackendKind::Apt, "files", &opts(), &["bash"]);
        assert_eq!(cmd.aux_program.as_deref(), Some("dpkg"));
        assert_eq!(cmd.args, ["-L", "bash"]);

        let mut o = opts();
        o.yes = true;
        let cmd = translate(BackendKind::Apt, "autoremove", &o, &[]);
        assert_eq!(cmd.args, ["-y", "autoremove"]);
        assert_eq!(cmd.kind, Kind::Simple);
        assert!(cmd.orphan_query.is_none());
    }

    #[test]
    fn pacman_autoremove_queries_orphans() {
        let cmd = translate(BackendKind::Pacman, "autoremove", &opts(), &[]);
        assert_eq!(cmd.kind, Kind::Autoremove);
        assert_eq!(cmd.orphan_query, Some(("bm".into(), vec!["-Qtdq".into()])));
    }

    #[test]
    fn backend_detection_from_name() {
        assert_eq!(kind_from_name("/usr/bin/apt-get"), BackendKind::Apt);
        assert_eq!(kind_from_name("paru"), BackendKind::Pacman);
        assert_eq!(kind_from_name("winget.exe"), BackendKind::Winget);
        assert_eq!(kind_from_name("mystery-tool"), BackendKind::Generic);
    }

    #[test]
    fn flatpak_list_and_count() {
        let list = translate(BackendKind::Flatpak, "list", &opts(), &[]);
        assert_eq!(list.args, ["list"]);
        let count = translate(BackendKind::Flatpak, "count", &opts(), &[]);
        assert_eq!(count.args, ["list", "--app"]);
        assert_eq!(count.kind, Kind::Count);
        assert_eq!(kind_from_name("flatpak"), BackendKind::Flatpak);
    }

    #[test]
    fn explicit_backend_override() {
        let mut cfg = Config::default_at(PathBuf::from("/tmp/pac/config.toml"));
        cfg.set("backend", "brew").unwrap();
        let cli = Cli::parse(["install", "jq"]).unwrap();
        let backend = Backend::resolve(&cfg, &cli).unwrap();
        assert_eq!(backend.kind, BackendKind::Brew);
    }
}
