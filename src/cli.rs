//! Argument parsing for `pac`.
//!
//! Global options are recognised both before and after the subcommand. Anything
//! we do not recognise is passed through verbatim to pacman so that pacman's
//! own flags always remain usable.

use std::fmt;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Default, Clone)]
pub struct Options {
    pub help: bool,
    pub version: bool,
    pub yes: bool,
    pub dry_run: bool,
    pub quiet: bool,
    pub verbose: bool,
    pub aur: bool,
    pub force: bool,
    pub installed: bool,
    pub explicit: bool,
    pub purge: bool,
    pub all: bool,
    pub needed: bool,
    pub asdeps: bool,
    pub asexplicit: bool,
    pub backend: Option<String>,
    pub shell: Option<String>,
    /// Optional dependency mode: ask | never | all.
    pub optional: Option<String>,
    /// Text filter for `pac history`.
    pub grep: Option<String>,
    pub history_install: bool,
    pub history_remove: bool,
    pub history_upgrade: bool,
    /// Use Chaos-AUR repository for installation.
    pub chaotic: bool,
    /// Interactive install menu.
    pub menu: bool,
    /// Disable automatic AUR/Chaotic-AUR fallback for missing packages.
    pub no_aur: bool,
}

#[derive(Debug, Default, Clone)]
pub struct Cli {
    pub subcommand: Option<String>,
    /// Positional arguments and unrecognised (pass-through) flags, in order.
    pub args: Vec<String>,
    pub opts: Options,
}

#[derive(Debug)]
pub struct ParseError(pub String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl Cli {
    pub fn parse<I, S>(args: I) -> Result<Self, ParseError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let raw: Vec<String> = args.into_iter().map(Into::into).collect();
        let mut cli = Cli::default();
        let mut idx = 0;
        let mut passthrough = false;

        while idx < raw.len() {
            let token = &raw[idx];
            if passthrough {
                cli.args.push(token.clone());
                idx += 1;
                continue;
            }

            if token == "--" {
                passthrough = true;
                idx += 1;
                continue;
            }

            if let Some(long) = token.strip_prefix("--") {
                match long {
                    "help" => cli.opts.help = true,
                    "version" => cli.opts.version = true,
                    "yes" | "noconfirm" => cli.opts.yes = true,
                    "dry-run" => cli.opts.dry_run = true,
                    "quiet" => cli.opts.quiet = true,
                    "verbose" => cli.opts.verbose = true,
                    "aur" => cli.opts.aur = true,
                    "force" => cli.opts.force = true,
                    "installed" => cli.opts.installed = true,
                    "explicit" => cli.opts.explicit = true,
                    "purge" => cli.opts.purge = true,
                    "all" => cli.opts.all = true,
                    "needed" => cli.opts.needed = true,
                    "asdeps" => cli.opts.asdeps = true,
                    "asexplicit" => cli.opts.asexplicit = true,
                    "backend" => {
                        idx += 1;
                        let value = raw
                            .get(idx)
                            .ok_or_else(|| ParseError("--backend requires a value".into()))?;
                        cli.opts.backend = Some(value.clone());
                    }
                    "shell" => {
                        idx += 1;
                        let value = raw
                            .get(idx)
                            .ok_or_else(|| ParseError("--shell requires a value".into()))?;
                        cli.opts.shell = Some(value.clone());
                    }
                    "optional" => {
                        idx += 1;
                        let value = raw.get(idx).ok_or_else(|| {
                            ParseError("--optional requires ask|never|all".into())
                        })?;
                        cli.opts.optional = Some(value.clone());
                    }
                    "no-optional" => cli.opts.optional = Some("never".into()),
                    "with-optional" => cli.opts.optional = Some("all".into()),
                    "chaotic" => cli.opts.chaotic = true,
                    "menu" => cli.opts.menu = true,
                    "no-aur" => cli.opts.no_aur = true,
                    "grep" => {
                        idx += 1;
                        let value = raw
                            .get(idx)
                            .ok_or_else(|| ParseError("--grep requires a pattern".into()))?;
                        cli.opts.grep = Some(value.clone());
                    }
                    "install"
                        if matches!(cli.subcommand.as_deref(), Some("history") | Some("log")) =>
                    {
                        cli.opts.history_install = true
                    }
                    "remove"
                        if matches!(cli.subcommand.as_deref(), Some("history") | Some("log")) =>
                    {
                        cli.opts.history_remove = true
                    }
                    "upgrade"
                        if matches!(cli.subcommand.as_deref(), Some("history") | Some("log")) =>
                    {
                        cli.opts.history_upgrade = true
                    }
                    _ => cli.args.push(token.clone()),
                }
                idx += 1;
                continue;
            }

            // Short flags only count as *our* flags when the entire cluster is
            // made of known short flags; e.g. `-yy` or `-Rs` pass straight through.
            if let Some(cluster) = token.strip_prefix('-') {
                if !cluster.is_empty() && cluster.chars().all(|c| "ynqvhV".contains(c)) {
                    for c in cluster.chars() {
                        match c {
                            'y' => cli.opts.yes = true,
                            'n' => cli.opts.dry_run = true,
                            'q' => cli.opts.quiet = true,
                            'v' => cli.opts.verbose = true,
                            'h' => cli.opts.help = true,
                            'V' => cli.opts.version = true,
                            _ => unreachable!(),
                        }
                    }
                    idx += 1;
                    continue;
                }
            }

            if cli.subcommand.is_none() {
                cli.subcommand = Some(token.clone());
            } else {
                cli.args.push(token.clone());
            }
            idx += 1;
        }

        Ok(cli)
    }
}

pub fn short_help() -> &'static str {
    "pac - one apt-like package command for every OS\n\n\
     Usage: pac [options] <command> [args...]\n\n\
     Auto-detects pacman, apt, dnf, zypper, apk, brew, winget, scoop, choco,\n\
     FreeBSD/Termux pkg, xbps, nix, emerge or eopkg (override with --backend).\n\n\
     Package commands:\n\
     \x20 install, add        Install packages\n\
     \x20 remove, uninstall    Remove packages (--purge for config/deps)\n\
     \x20 update              Refresh package databases\n\
     \x20 upgrade             Full system upgrade\n\
     \x20 search <text>       Search repositories (--installed: local only)\n\
     \x20 show <pkg>          Show package info\n\
     \x20 list                List installed packages\n\
     \x20 autoremove          Remove orphan packages\n\
     \x20 clean               Clean package cache (--all: aggressive)\n\
     \x20 files <pkg>         List files owned by a package\n\
     \x20 owns <path>         Find the package owning a path\n\
     \x20 check [pkg]         Verify package files\n\
     \x20 count               Print the number of installed packages\n\
     \x20 history [n]         Show the backend's log (--install/--remove/--upgrade/--grep)\n\
     \x20 optional <pkg>      List optional deps / Recommends for a package\n\
     \x20 why <pkg>           Show what depends on a package\n\
     \x20 stats               Installed counts, orphans and cache size
     \x20 aur search <t>     Search the Arch User Repository
     \x20 aur install <pkg>  Build/install an AUR package with git+makepkg
     \x20 flatpak <cmd>      Install/search/list/update flatpak apps (Flathub)
     \x20 self-update       Check GitHub Releases and update pac itself
     \x20 chaotic enable    Enable Chaos-AUR repository (Arch)
     \x20 chaotic search T  Search Chaos-AUR
     \x20 chaotic install P Install a package from Chaos-AUR
     \x20 aur search T      Search AUR (+ Chaos-AUR if enabled/--chaotic)
     \x20 aur install P     Install from Chaos-AUR or build from the AUR
     \x20 install --menu    Pick packages interactively before installing\n\
     \x20 doctor              Environment health check\n\
     \x20 status              Show detected OS, backend and shell\n\n\
     Shell config setup:\n\
     \x20 setup               Install aliases + completion into your shell rc file\n\
     \x20 alias               List/add/remove custom aliases\n\
     \x20 config              Inspect or change pac settings\n\
     \x20 completion          Print the shell completion script\n\
     \x20 teardown            Remove the managed block\n\n\
     Options:\n\
     \x20 -y, --yes, --noconfirm  Assume yes (native non-interactive flag)\n\
     \x20 -n, --dry-run           Print the translated command without running it\n\
     \x20 -q, --quiet             Pass -q to the backend (less output)\n\
     \x20 -v, --verbose           Print the command being executed\n\
     \x20 --aur                   Use the configured AUR helper (paru/yay)\n\
     \x20 --no-aur                Do not fall back to AUR/Chaotic-AUR when a package\n\
     \x20                          is not found in the configured repositories\n\
     \x20 --backend <bin>         Override the detected backend\n\
     \x20 --optional <mode>       Optional deps on install: ask, never, all\n\
     \x20 --with-optional         Shortcut for --optional all\n\
     \x20 --no-optional           Shortcut for --optional never\n\
     \x20 --shell <name>          bash, zsh, fish or powershell (for setup)\n\
     \x20 --needed                Do not reinstall up-to-date packages\n\
     \x20 --purge                 Remove deps + backup configs\n\
     \x20 --installed             Search/show installed packages\n\
     \x20 --explicit              List explicitly installed packages\n\
     \x20 --force                 Force refresh or full clean\n\
     \x20 --all                   Same as --force for clean\n\
     \x20 -h, --help               Show this help\n\
     \x20 -V, --version            Show version\n\n\
     Unrecognised flags are forwarded to the backend verbatim.\n\
     Examples:\n\
     \x20 sudo pac install firefox\n\
     \x20 pac update && pac upgrade -y\n\
     \x20 pac setup --shell zsh --sudo-wrap\n\
     \x20 pac alias add aur 'pac --aur'\n\n\
     Run 'pac help <command>' for command-specific details."
}

pub fn command_help(cmd: &str) -> Option<&'static str> {
    match cmd {
        "install" | "add" => Some(
            "install [options] <pkgs...>\n\n\
             Translates to the detected backend's install command (e.g. pacman -S,\n\
             apt install, dnf install, brew install, winget install). Mutating\n\
             commands elevate with sudo/doas on Unix when you are not root.\n\n\
             Optional dependencies (pacman Optional Deps, apt Recommends/Suggests,\n\
             dnf/zypper Recommends) are shown before installing so you can pick\n\
             which extras to include: `ask` (default on a terminal), `never`, or\n\
             `all`. Use --optional <mode>, --with-optional, --no-optional, or set\n\
             optional_deps in config. -y/--yes skips the prompt.\n\n\
             Options: -y/--yes, --needed, --asdeps, --asexplicit, --aur, --no-aur,\n\
             -n/--dry-run, plus any backend-specific flag.\n\n\
             If a package is not found in the configured repositories (pacman),\n\
             pac builds it from the AUR, trying Chaotic-AUR first when it is\n\
             enabled. Use --no-aur to disable that fallback.",
        ),
        "remove" | "uninstall" => Some(
            "remove [options] <pkgs...>\n\n\
             Translates to the backend's remove command; `--purge` also removes\n\
             unused dependencies and backup configuration where supported.",
        ),
        "setup" => Some(
            "setup [options]\n\n\
             Installs a managed block into your shell rc file (bash, zsh, fish or\n\
             PowerShell) containing your configured aliases and completion.\n\n\
             Options:\n\
             \x20 --shell <name>     bash, zsh, fish, powershell (auto-detected)\n\
             \x20 --bashrc <path>    Target rc file instead of the default\n\
             \x20 --sudo-wrap        Generate functions that call sudo automatically\n\
             \x20 --no-completion    Do not write/source completion\n\
             \x20 --sudoers          Linux only: add pac's dir to sudo secure_path\n\
             \x20 -n, --dry-run       Show what would be written\n\n\
             Run `pac teardown` to remove the managed block again.",
        ),
        "alias" => Some(
            "alias <list|add|remove|apply> [name] [target]\n\n\
             Manage aliases generated by `pac setup`.\n\n\
             \x20 pac alias list\n\
             \x20 pac alias add apt-get\n\
             \x20 pac alias add aur 'pac --aur'\n\
             \x20 pac alias remove apt-get\n\n\
             Aliases are stored in ~/.config/pac/config.toml and applied to\n\
             your shell rc file automatically when a managed block is present.",
        ),
        "config" => Some(
            "config <show|path|get|set> [key] [value]\n\n\
             Keys: backend (default \"auto\"), aur_helper (\"auto\"|paru|yay|none),\n\
             optional_deps (\"ask\"|\"never\"|\"all\"), sudo_wrap (true|false),\n\
             shell (auto|bash|zsh|fish|powershell), bashrc (optional custom rc path).",
        ),
        _ => None,
    }
}
