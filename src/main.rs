mod aur;
mod backends;
mod cli;
mod commands;
mod config;
mod downloader;
mod optional;
mod runner;
mod release;
mod setup;
mod updater;

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use backends::{Backend, BackendKind};
use cli::{command_help, short_help, Cli, VERSION};
use config::Config;
use setup::{rc_path, SetupOptions, Shell};

const EXIT_USAGE: u8 = 2;
const EXIT_ERROR: u8 = 1;

fn main() -> ExitCode {
    let cli = match Cli::parse(std::env::args().skip(1)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("pac: {e}");
            return ExitCode::from(EXIT_USAGE);
        }
    };

    if cli.opts.version {
        println!("pac {VERSION}");
        return ExitCode::SUCCESS;
    }

    let Some(subcommand) = cli.subcommand.as_deref() else {
        println!("{}", short_help());
        return ExitCode::SUCCESS;
    };

    if cli.opts.help || subcommand == "help" || subcommand == "--help" || subcommand == "-h" {
        if subcommand == "help" {
            if let Some(topic) = cli.args.first() {
                if let Some(text) = command_help(topic) {
                    println!("{text}");
                    return ExitCode::SUCCESS;
                }
                eprintln!("pac: no help topic '{topic}'");
                return ExitCode::from(EXIT_USAGE);
            }
        }
        println!("{}", short_help());
        return ExitCode::SUCCESS;
    }

    if subcommand == "version" {
        println!("pac {VERSION}");
        return ExitCode::SUCCESS;
    }

    let mut config = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("pac: {e}");
            return ExitCode::from(EXIT_ERROR);
        }
    };

    let cmd = commands::canonical_subcommand(subcommand);
    let result = match cmd {
        "setup" => cmd_setup(&cli, &mut config),
        "alias" => cmd_alias(&cli, &mut config),
        "config" => cmd_config(&cli, &mut config),
        "completion" => {
            let shell = Shell::detect(cli.opts.shell.as_deref(), config.shell.as_deref());
            println!("{}", setup::render_completion(&config, shell));
            Ok(String::new())
        }
        "teardown" => cmd_teardown(&cli, &config),
        "history" => {
            let mut args = cli.args.clone();
            let count = match args.first() {
                Some(s) => match s.parse::<usize>() {
                    Ok(n) if n > 0 => {
                        args.remove(0);
                        n
                    }
                    _ => return fail("history expects a positive line count"),
                },
                None => 50,
            };
            let mut filtered = cli.clone();
            filtered.args = args;
            let log = Backend::resolve(&config, &cli)
                .ok()
                .and_then(|b| b.log_path());
            runner::show_history(count, log, &filtered)
                .map(|_| String::new())
                .map_err(|e| e.to_string())
        }
        "aur" => match cli.args.first().map(String::as_str) {
            None | Some("list") => {
                Ok("usage: pac aur search <term> | pac aur install <pkg> [flags]".into())
            }
            Some("search") => match cli.args.get(1) {
                Some(term) => {
                    let include_chaotic = cli.opts.chaotic || aur::chaotic_enabled();
                    aur::search(term, include_chaotic)
                        .map(|_| String::new())
                        .map_err(|e| e.to_string())
                }
                None => Err("aur search requires a query".into()),
            },
            Some("install") => match cli.args.get(1) {
                Some(pkg) => {
                    let noconfirm = cli.args[2..]
                        .iter()
                        .any(|a| a == "-y" || a == "--yes" || a == "--noconfirm");
                    let prefer_chaotic = cli.opts.chaotic || aur::chaotic_enabled();
                    aur::install(pkg, noconfirm, prefer_chaotic)
                        .map(|_| String::new())
                        .map_err(|e| e.to_string())
                }
                None => Err("aur install requires a package name".into()),
            },
            Some(other) => Err(format!(
                "unknown aur subcommand '{other}' (use search or install)"
            )),
        },
        "flatpak" => {
            // `pac flatpak <install|search|list|update|remove> <app...>`
            // delegates to the flatpak backend.
            let sub = cli.args.first().map(String::as_str);
            let mapped = match sub {
                Some("install") => "install",
                Some("search") => "search",
                Some("list") => "list",
                Some("update") | Some("upgrade") => "update",
                Some("remove") | Some("uninstall") => "remove",
                Some(other) => return fail(&format!("unknown flatpak subcommand '{other}'")),
                None => {
                    return fail("usage: pac flatpak <install|search|list|update|remove> <app>")
                }
            };
            let mut flatpak_cli = cli.clone();
            flatpak_cli.opts.backend = Some("flatpak".into());
            flatpak_cli.args = cli.args[1..].to_vec();
            let built = match commands::build(mapped, &flatpak_cli, &config) {
                Ok(b) => b,
                Err(e) => return fail(&e.to_string()),
            };
            runner::run(&built, &flatpak_cli, &config)
                .map(|_| String::new())
                .map_err(|e| e.to_string())
        }
        "self-update" | "update-pac" => updater::self_update(cli.opts.yes)
            .map(|updated| {
                if updated {
                    format!(
                        "pac updated to {} (restart to use it)",
                        updater::current_version()
                    )
                } else {
                    String::new()
                }
            })
            .map_err(|e| e.to_string()),
        "release" => release::run(&cli.args, cli.opts.dry_run, cli.opts.yes),
        "chaotic" => run_chaotic(&cli, &config),
        "optional" => {
            let backend = match Backend::resolve(&config, &cli) {
                Ok(b) => b,
                Err(e) => return fail(&e.to_string()),
            };
            runner::show_optional(&backend, &cli.args)
                .map(|_| String::new())
                .map_err(|e| e.to_string())
        }
        "why" => {
            let package = match cli.args.first() {
                Some(p) => p,
                None => return fail("why requires a package name"),
            };
            let backend = match Backend::resolve(&config, &cli) {
                Ok(b) => b,
                Err(e) => return fail(&e.to_string()),
            };
            runner::show_why(&backend, package)
                .map(|_| String::new())
                .map_err(|e| e.to_string())
        }
        "stats" => {
            let backend = match Backend::resolve(&config, &cli) {
                Ok(b) => b,
                Err(e) => return fail(&e.to_string()),
            };
            runner::show_stats(&backend)
                .map(|_| String::new())
                .map_err(|e| e.to_string())
        }
        "doctor" => runner::doctor(&config, &cli)
            .map(|_| String::new())
            .map_err(|e| e.to_string()),
        "status" => {
            let backend = match Backend::resolve(&config, &cli) {
                Ok(b) => b,
                Err(e) => return fail(&e.to_string()),
            };
            let shell = Shell::detect(cli.opts.shell.as_deref(), config.shell.as_deref());
            Ok(format!(
                "OS: {}\nBackend: {} ({})\nShell: {}\nNeeds root: {}\nOptional deps: {}\nConfig: {}",
                backends::detect_os_release(),
                backend.kind.label(),
                backend.program,
                shell.name(),
                backend.kind.needs_root(),
                config.optional_deps,
                config.path.display()
            ))
        }
        _ => run_package_command(subcommand, &cli, &config),
    };

    match result {
        Ok(message) => {
            if !message.is_empty() {
                println!("{message}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => fail(&err),
    }
}

/// Interactive numbered menu for installing multiple packages.
fn interactive_menu(pkgs: &[String]) -> Result<Vec<String>, String> {
    println!("Select packages to install (numbers/ranges, 'a' all, Enter none):");
    for (i, p) in pkgs.iter().enumerate() {
        println!("  [{}] {p}", i + 1);
    }
    print!("> ");
    use std::io::Write;
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let picks = optional::parse_selection(&line, pkgs.len());
    Ok(picks.into_iter().map(|i| pkgs[i].clone()).collect())
}

const CROSS_PLATFORM: &[&str] = &[
    "firefox",
    "code",
    "cursor",
    "discord",
    "spotify",
    "slack",
    "vlc",
    "obs-studio",
    "steam",
    "docker-desktop",
    "libreoffice",
    "thunderbird",
    "gimp",
    "inkscape",
];

/// If a package exists in both the native backend and Flatpak, ask which to use.
fn maybe_prompt_flatpak(cli: &Cli) -> Result<Option<Cli>, String> {
    if cli.opts.chaotic || cli.opts.menu {
        return Ok(None);
    }
    if !downloader::command_exists("flatpak") {
        return Ok(None);
    }
    if cli.opts.backend.is_some() {
        return Ok(None);
    }
    let pkgs: Vec<&str> = cli
        .args
        .iter()
        .map(|s| s.as_str())
        .filter(|s| !s.starts_with('-'))
        .collect();
    if pkgs.len() != 1 {
        return Ok(None);
    }
    let pkg = pkgs[0];
    if !CROSS_PLATFORM.iter().any(|c| c.eq_ignore_ascii_case(pkg)) {
        return Ok(None);
    }
    if cli.opts.dry_run || cli.opts.yes {
        return Ok(None);
    }
    if !std::io::stdin().is_terminal() {
        return Ok(None);
    }
    let backend = Backend::resolve(
        &Config::default_at(std::path::PathBuf::from("/tmp/pac/config.toml")),
        cli,
    )
    .map(|b| b.kind.label().to_string())
    .unwrap_or_else(|_| "native".to_string());
    println!("[pac] '{pkg}' is available both natively and via Flatpak.");
    print!("Install via {backend} (Enter) or flatpak (f) [default {backend}]: ");
    use std::io::Write;
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let answer = line.trim().to_ascii_lowercase();
    if answer == "f" {
        let mut forced = cli.clone();
        forced.opts.backend = Some("flatpak".into());
        return Ok(Some(forced));
    }
    Ok(None)
}

/// Default package-command dispatch, including .deb and native AUR handling.
fn run_package_command(subcommand: &str, cli: &Cli, config: &Config) -> Result<String, String> {
    if subcommand == "update" {
        // Offer to update pac itself before refreshing packages.
        if let Ok(release) = updater::latest_release() {
            let latest = updater::strip_v(&release.tag);
            if updater::needs_update(&updater::current_version(), &latest)
                && (cli.opts.yes || std::io::stdout().is_terminal())
                && (cli.opts.yes || {
                    print!("[pac] new pac {latest} available; update it now? [Y/n] ");
                    use std::io::Write;
                    let mut line = String::new();
                    let _ = std::io::stdout().flush();
                    let _ = std::io::stdin().read_line(&mut line);
                    line.trim().is_empty() || line.trim().eq_ignore_ascii_case("y")
                })
            {
                let _ = updater::self_update(true);
            }
        }
    }

    if cli.opts.chaotic && subcommand == "install" {
        let pkgs: Vec<&String> = cli.args.iter().filter(|a| !a.starts_with('-')).collect();
        if pkgs.is_empty() {
            return Err("chaotic install requires at least one package".into());
        }
        aur::ensure_chaotic()?;
        for p in &pkgs {
            aur::install_chaotic(p, true).map_err(|e| e.to_string())?;
        }
        return Ok(format!(
            "chaotic install exit code: 0 ({} package(s))",
            pkgs.len()
        ));
    }

    if cli.opts.menu && subcommand == "install" {
        let pkgs: Vec<String> = cli
            .args
            .iter()
            .filter(|a| !a.starts_with('-'))
            .cloned()
            .collect();
        if pkgs.is_empty() {
            return Err("install --menu requires package names".into());
        }
        let selected = interactive_menu(&pkgs)?;
        if selected.is_empty() {
            return Ok("nothing selected".into());
        }
        let mut menu_cli = cli.clone();
        menu_cli.args = selected.clone();
        let built = commands::build(subcommand, &menu_cli, config).map_err(|e| e.to_string())?;
        return runner::run(&built, &menu_cli, config)
            .map(|_| String::new())
            .map_err(|e| e.to_string());
    }

    if subcommand == "install" {
        if let Some(forced) = maybe_prompt_flatpak(cli)? {
            return run_package_command(subcommand, &forced, config);
        }
        let archive = cli.args.iter().find(|a| {
            let l = a.to_ascii_lowercase();
            l.ends_with(".deb")
                || l.ends_with(".rpm")
                || l.ends_with(".pkg.tar.zst")
                || l.ends_with(".pkg.tar.xz")
                || l.ends_with(".pkg.tar.gz")
                || (a.starts_with("http")
                    && (l.ends_with(".deb")
                        || l.ends_with(".rpm")
                        || l.ends_with(".pkg.tar.zst")
                        || l.ends_with(".pkg.tar.xz")
                        || l.ends_with(".pkg.tar.gz")))
        });
        if let Some(pkg) = archive {
            let code = runner::archive_install(pkg, cli.opts.yes, cli.opts.dry_run)
                .map_err(|e| e.to_string())?;
            return Ok(format!("archive install exit code: {code}"));
        }
    }
    if cli.opts.aur && subcommand == "install" && backends::aur_helper_available().is_none() {
        let pkgs: Vec<String> = cli
            .args
            .iter()
            .filter(|a| !a.starts_with('-'))
            .cloned()
            .collect();
        if pkgs.is_empty() {
            return Err("aur install requires a package name".into());
        }
        for p in pkgs {
            aur::install(&p, cli.opts.yes, cli.opts.chaotic || aur::chaotic_enabled())
                .map_err(|e| e.to_string())?;
        }
        return Ok(String::new());
    }
    let built = commands::build(subcommand, cli, config).map_err(|e| e.to_string())?;
    if subcommand == "install" {
        let code = runner::run(&built, cli, config).map_err(|e| e.to_string())?;
        if code == 0 {
            return Ok(String::new());
        }
        let can_fallback =
            !cli.opts.no_aur && !cli.opts.aur && built.backend == BackendKind::Pacman;
        if !can_fallback {
            return Err(format!(
                "install failed with exit code {code}; see the error above"
            ));
        }
        let backend = Backend::new(built.backend, built.program.clone());
        let missing: Vec<String> = built
            .install_targets
            .iter()
            .filter(|p| backend.package_available(p) == Some(false))
            .cloned()
            .collect();
        if missing.is_empty() {
            return Err(format!(
                "install failed with exit code {code}; see the error above"
            ));
        }
        println!(
            "[pac] not found in the configured repositories: {}",
            missing.join(", ")
        );
        println!("[pac] trying the AUR (Chaotic-AUR first when enabled)...");
        for pkg in missing {
            aur::install(
                &pkg,
                cli.opts.yes,
                cli.opts.chaotic || aur::chaotic_enabled(),
            )
            .map_err(|e| e.to_string())?;
        }
        return Ok(String::new());
    }
    runner::run(&built, cli, config)
        .map(|_| String::new())
        .map_err(|e| e.to_string())
}

fn run_chaotic(cli: &Cli, _config: &Config) -> Result<String, String> {
    let sub = cli.args.first().map(String::as_str).unwrap_or("");
    let noconfirm = cli.opts.yes;
    match sub {
        "enable" => {
            aur::ensure_chaotic()?;
            Ok("Chaotic-AUR enabled (repo added and sync started).".into())
        }
        "search" => {
            let term = cli.args.get(1).ok_or("chaotic search requires a query")?;
            aur::search_chaotic(term)?;
            Ok(String::new())
        }
        "install" => {
            let pkg = cli
                .args
                .get(1)
                .ok_or("chaotic install requires a package name")?;
            aur::install_chaotic(pkg, noconfirm)?;
            Ok(format!("installed {pkg} from Chaotic-AUR"))
        }
        _ => Ok("usage: pac chaotic enable|search <term>|install <pkg>".into()),
    }
}

fn fail(message: &str) -> ExitCode {
    eprintln!("pac: {message}");
    ExitCode::from(EXIT_ERROR)
}

/// Parse setup/teardown-specific flags forwarded by the global parser.
fn setup_options(args: &[String], dry_run: bool) -> Result<SetupOptions, String> {
    let mut opts = SetupOptions {
        completion: true,
        dry_run,
        ..Default::default()
    };
    let mut idx = 0;
    while idx < args.len() {
        let arg = args[idx].as_str();
        match arg {
            "--bashrc" | "--rcfile" => {
                idx += 1;
                let value = args
                    .get(idx)
                    .ok_or("--bashrc requires a path".to_string())?;
                opts.bashrc = Some(PathBuf::from(value));
            }
            "--shell" => {
                idx += 1;
                let value = args.get(idx).ok_or("--shell requires a name".to_string())?;
                opts.shell = Some(parse_shell(value)?);
            }
            "--sudo-wrap" => opts.sudo_wrap = Some(true),
            "--no-sudo-wrap" => opts.sudo_wrap = Some(false),
            "--no-completion" => opts.completion = false,
            "--sudoers" => opts.sudoers = true,
            other if other.starts_with("--bashrc=") => {
                opts.bashrc = Some(PathBuf::from(&other["--bashrc=".len()..]));
            }
            other if other.starts_with("--shell=") => {
                opts.shell = Some(parse_shell(&other["--shell=".len()..])?);
            }
            other => return Err(format!("unknown setup option '{other}'")),
        }
        idx += 1;
    }
    Ok(opts)
}

fn parse_shell(name: &str) -> Result<Shell, String> {
    match name.to_ascii_lowercase().as_str() {
        "bash" | "sh" => Ok(Shell::Bash),
        "zsh" => Ok(Shell::Zsh),
        "fish" => Ok(Shell::Fish),
        "powershell" | "pwsh" => Ok(Shell::Powershell),
        other => Err(format!(
            "unsupported shell '{other}' (use bash, zsh, fish or powershell)"
        )),
    }
}

fn resolved_shell(opts: &SetupOptions, config: &Config) -> Shell {
    Shell::detect(
        opts.shell.map(Shell::name).or(config.shell.as_deref()),
        config.shell.as_deref(),
    )
}

/// Regenerate the managed block and completion file without setup chatter.
fn apply_block(config: &Config, opts: &SetupOptions) -> Result<bool, String> {
    let shell = resolved_shell(opts, config);
    let rcfile = rc_path(opts.bashrc.as_deref(), config.bashrc.as_deref(), shell);
    if opts.completion {
        setup::write_completion(config, shell).map_err(|e| e.to_string())?;
    }
    let block = setup::render_block(config, opts, shell);
    setup::install_block(&rcfile, &block).map_err(|e| e.to_string())
}

fn cmd_setup(cli: &Cli, config: &mut Config) -> Result<String, String> {
    let mut opts = setup_options(&cli.args, cli.opts.dry_run)?;
    if opts.shell.is_none() {
        if let Some(name) = &cli.opts.shell {
            opts.shell = Some(parse_shell(name)?);
        }
    }
    let shell = resolved_shell(&opts, config);
    let rcfile = rc_path(opts.bashrc.as_deref(), config.bashrc.as_deref(), shell);
    let completion_path = config.completion_path_for(shell.completion_ext());
    let explicit_rc = opts.bashrc.is_some();
    let explicit_shell = opts.shell.is_some();

    if !opts.dry_run {
        let mut dirty = false;
        if explicit_rc && config.bashrc.as_deref() != Some(rcfile.as_path()) {
            config.bashrc = Some(rcfile.clone());
            dirty = true;
        }
        if explicit_shell && config.shell.as_deref() != Some(shell.name()) {
            config.shell = Some(shell.name().into());
            dirty = true;
        }
        if dirty {
            config.save().map_err(|e| e.to_string())?;
        }
    }
    opts.bashrc = Some(rcfile.clone());
    opts.shell = Some(shell);

    let block = setup::render_block(config, &opts, shell);
    let completion = setup::render_completion(config, shell);

    if opts.sudoers {
        setup::install_sudoers(opts.dry_run).map_err(|e| e.to_string())?;
    }

    if opts.dry_run {
        let mut out = format!(
            "[pac] would update {} ({}):\n{block}",
            rcfile.display(),
            shell.name()
        );
        if opts.completion {
            out.push_str(&format!(
                "[pac] would write {} ({} lines of completion)\n",
                completion_path.display(),
                completion.lines().count()
            ));
        }
        return Ok(out.trim_end().to_string());
    }

    let mut notes = Vec::new();
    if opts.completion {
        let path = setup::write_completion(config, shell).map_err(|e| e.to_string())?;
        notes.push(format!(
            "Wrote {} completion to {}",
            shell.name(),
            path.display()
        ));
    }
    let changed = setup::install_block(&rcfile, &block).map_err(|e| e.to_string())?;
    notes.push(format!(
        "{} {}",
        if changed {
            "Updated"
        } else {
            "Already up to date:"
        },
        rcfile.display()
    ));
    let reload = match shell {
        Shell::Powershell => format!("Run `. {}` to activate.", rcfile.display()),
        _ => format!("Run `source {}` to activate.", rcfile.display()),
    };
    notes.push(reload);

    if setup::in_sudo_secure_path() == Some(false) && !setup::is_root() {
        notes.push(
            "Note: pac is outside sudo's secure_path, so `sudo pac` may not find it. \
             Install pac into /usr/local/bin or run `sudo pac setup --sudoers`."
                .into(),
        );
    }
    Ok(notes.join("\n"))
}

fn cmd_teardown(cli: &Cli, config: &Config) -> Result<String, String> {
    let mut opts = setup_options(&cli.args, cli.opts.dry_run)?;
    if opts.shell.is_none() {
        if let Some(name) = &cli.opts.shell {
            opts.shell = Some(parse_shell(name)?);
        }
    }
    let shell = resolved_shell(&opts, config);
    let rcfile = rc_path(opts.bashrc.as_deref(), config.bashrc.as_deref(), shell);
    let completion_path = config.completion_path_for(shell.completion_ext());
    if opts.dry_run {
        return Ok(format!(
            "[pac] would remove the managed block from {} and delete {}",
            rcfile.display(),
            completion_path.display()
        ));
    }
    let removed = setup::remove_block(&rcfile).map_err(|e| e.to_string())?;
    let deleted_completion = match std::fs::remove_file(&completion_path) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(format!("cannot remove {}: {e}", completion_path.display())),
    };
    Ok(match (removed, deleted_completion) {
        (true, true) => "Removed managed block and completion file.".into(),
        (true, false) => "Removed managed block from rc file.".into(),
        (false, _) => "No managed block found in rc file.".into(),
    })
}

fn cmd_alias(cli: &Cli, config: &mut Config) -> Result<String, String> {
    match cli.args.first().map(String::as_str) {
        None | Some("list") => {
            if config.aliases.is_empty() {
                return Ok("No aliases configured.".into());
            }
            let mut out = String::from("Configured aliases:\n");
            for (name, target) in &config.aliases {
                out.push_str(&format!("  {name} = {target}\n"));
            }
            Ok(out.trim_end().to_string())
        }
        Some("add") => {
            let name = cli
                .args
                .get(1)
                .ok_or("usage: pac alias add <name> [target]")?;
            let target = cli.args.get(2).map(String::as_str).unwrap_or("pac");
            let replaced = config.add_alias(name, target).map_err(|e| e.to_string())?;
            config.save().map_err(|e| e.to_string())?;
            let mut out = format!(
                "{} alias {name} = {target}",
                if replaced { "Updated" } else { "Added" }
            );
            match apply_block(
                config,
                &SetupOptions {
                    completion: true,
                    ..Default::default()
                },
            ) {
                Ok(_) => out.push_str("\nReload your shell config to activate."),
                Err(e) => out.push_str(&format!("\nWarning: could not update shell config: {e}")),
            }
            Ok(out)
        }
        Some("remove") => {
            let name = cli.args.get(1).ok_or("usage: pac alias remove <name>")?;
            if !config.remove_alias(name).map_err(|e| e.to_string())? {
                return Err(format!("alias '{name}' does not exist"));
            }
            config.save().map_err(|e| e.to_string())?;
            let mut out = format!("Removed alias {name}");
            match apply_block(
                config,
                &SetupOptions {
                    completion: true,
                    ..Default::default()
                },
            ) {
                Ok(_) => out.push_str("\nReload your shell config to activate."),
                Err(e) => out.push_str(&format!("\nWarning: could not update shell config: {e}")),
            }
            Ok(out)
        }
        Some("apply") => {
            apply_block(
                config,
                &SetupOptions {
                    completion: true,
                    ..Default::default()
                },
            )?;
            Ok("Updated shell config. Reload it to activate.".into())
        }
        Some(other) => Err(format!(
            "unknown alias action '{other}' (use list, add, remove, apply)"
        )),
    }
}

fn cmd_config(cli: &Cli, config: &mut Config) -> Result<String, String> {
    match cli.args.first().map(String::as_str) {
        None | Some("show") => {
            let shell = Shell::detect(None, config.shell.as_deref());
            Ok(format!(
                "Config file: {}\n  backend    = {}\n  aur_helper = {}\n  sudo_wrap  = {}\n  shell      = {}\n  bashrc     = {}\n  aliases    = {}",
                config.path.display(),
                config.backend,
                config.aur_helper,
                config.sudo_wrap,
                shell.name(),
                config
                    .bashrc
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "(default)".into()),
                config.aliases.len()
            ))
        }
        Some("path") => Ok(config.path.display().to_string()),
        Some("get") => {
            let key = cli.args.get(1).ok_or("usage: pac config get <key>")?;
            config
                .get(key)
                .ok_or_else(|| format!("unknown setting '{key}'"))
        }
        Some("set") => {
            let key = cli
                .args
                .get(1)
                .ok_or("usage: pac config set <key> <value>")?;
            let value = cli
                .args
                .get(2)
                .ok_or("usage: pac config set <key> <value>")?;
            let old_bashrc = if key == "bashrc" {
                config.bashrc.clone()
            } else {
                None
            };
            config.set(key, value).map_err(|e| e.to_string())?;
            config.save().map_err(|e| e.to_string())?;
            let mut out = format!("{key} = {value}");
            if key == "bashrc" {
                if let Some(old) = old_bashrc {
                    if Some(&old) != config.bashrc.as_ref() {
                        setup::remove_block(&old).map_err(|e| e.to_string())?;
                    }
                }
            }
            if matches!(key.as_str(), "sudo_wrap" | "shell") {
                if let Err(e) = apply_block(
                    config,
                    &SetupOptions {
                        completion: true,
                        ..Default::default()
                    },
                ) {
                    out.push_str(&format!("\nWarning: could not update shell config: {e}"));
                }
            }
            Ok(out)
        }
        Some(other) => Err(format!(
            "unknown config action '{other}' (use show, path, get, set)"
        )),
    }
}
