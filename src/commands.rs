//! Command aliases and high-level dispatch into the detected backend.

pub use crate::backends::{Backend, CommandError, PackageCommand};
use crate::cli::Cli;
use crate::config::Config;

pub fn canonical_subcommand(name: &str) -> &str {
    match name {
        "add" | "in" => "install",
        "uninstall" | "rm" | "del" => "remove",
        "refresh" => "update",
        "up" | "full-upgrade" | "dist-upgrade" => "upgrade",
        "find" | "s" => "search",
        "info" => "show",
        "ls" | "installed" => "list",
        "autoclean" => "clean",
        "prune" | "orphans" => "autoremove",
        "fl" => "files",
        "which" => "owns",
        "verify" | "ck" => "check",
        "log" => "history",
        "optdeps" => "optional",
        "rdepends" => "why",
        "init" => "setup",
        "aliases" => "alias",
        "completions" => "completion",
        "uninstall-config" => "teardown",
        other => other,
    }
}

const PACKAGE_COMMANDS: &[&str] = &[
    "install",
    "remove",
    "update",
    "upgrade",
    "search",
    "show",
    "list",
    "clean",
    "autoremove",
    "files",
    "owns",
    "check",
    "count",
];

pub fn build(subcommand: &str, cli: &Cli, config: &Config) -> Result<PackageCommand, CommandError> {
    let cmd = canonical_subcommand(subcommand);
    if !PACKAGE_COMMANDS.contains(&cmd) {
        return Err(CommandError(format!(
            "unknown command '{subcommand}' (try `pac --help`)"
        )));
    }
    let backend = Backend::resolve(config, cli)?;
    backend.translate(cmd, &cli.opts, &cli.args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn parse(args: &[&str]) -> Cli {
        Cli::parse(args.iter().copied()).unwrap()
    }

    fn pacman_cfg() -> Config {
        let mut cfg = Config::default_at(PathBuf::from("/tmp/pac/config.toml"));
        cfg.set("backend", "pacman").unwrap();
        cfg
    }

    #[test]
    fn apt_style_mappings_on_pacman() {
        let cases: &[(&[&str], &[&str])] = &[
            (&["install", "firefox"], &["-S", "firefox"]),
            (
                &["add", "-y", "--needed", "vim"],
                &["-S", "--needed", "--noconfirm", "vim"],
            ),
            (&["remove", "--purge", "foo"], &["-R", "-n", "-s", "foo"]),
            (&["update"], &["-Sy"]),
            (&["update", "--force", "-y"], &["-Syy", "--noconfirm"]),
            (&["upgrade", "-y"], &["-Syu", "--noconfirm"]),
            (&["search", "rust"], &["-Ss", "rust"]),
            (&["search", "--installed", "rust"], &["-Qs", "rust"]),
            (&["show", "rust"], &["-Si", "rust"]),
            (&["list", "--explicit", "--quiet"], &["-Qeq"]),
            (&["clean"], &["-Sc"]),
            (&["clean", "--all"], &["-Scc"]),
            (&["files", "bash"], &["-Ql", "bash"]),
            (&["owns", "/bin/bash"], &["-Qo", "/bin/bash"]),
            (&["check"], &["-Qkk"]),
            (&["autoremove"], &["-Rns"]),
            (&["count"], &["-Q"]),
        ];
        for (args, expected) in cases {
            let cli = parse(args);
            let cmd = build(&cli.subcommand.clone().unwrap(), &cli, &pacman_cfg()).unwrap();
            assert_eq!(cmd.args, *expected, "args: {args:?}");
        }
    }

    #[test]
    fn passthrough_flags_are_reordered_before_targets() {
        let cli = parse(&["install", "foo", "--overwrite", "*", "bar"]);
        let cmd = build("install", &cli, &pacman_cfg()).unwrap();
        assert_eq!(cmd.args, ["-S", "--overwrite", "*", "foo", "bar"]);
    }

    #[test]
    fn missing_targets_are_rejected() {
        for args in [&["install"][..], &["remove"][..], &["search"][..]] {
            let cli = parse(args);
            assert!(build(&cli.subcommand.clone().unwrap(), &cli, &pacman_cfg()).is_err());
        }
    }
}
