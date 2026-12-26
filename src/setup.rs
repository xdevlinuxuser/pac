//! Shell config setup: managed aliases, completions and sudo helpers across
//! bash, zsh, fish and PowerShell on Linux, macOS, BSD and Windows.

use std::fmt;
use std::fs;
#[cfg(target_os = "linux")]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::Command;

use crate::config::{home_dir, Config, ConfigError};

pub const BEGIN: &str = "# >>> pac setup >>>";
pub const END: &str = "# >>> pac setup end <<<";

#[cfg(target_os = "linux")]
const STANDARD_SECURE_PATH: &str =
    "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
    Powershell,
}

impl Shell {
    pub fn detect(explicit: Option<&str>, configured: Option<&str>) -> Self {
        let chosen = explicit
            .map(str::to_string)
            .or_else(|| configured.map(str::to_string))
            .or_else(|| {
                std::env::var_os("SHELL").and_then(|s| {
                    Path::new(&s)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_ascii_lowercase)
                })
            });
        match chosen.as_deref() {
            Some("bash") | Some("sh") => Shell::Bash,
            Some("zsh") => Shell::Zsh,
            Some("fish") => Shell::Fish,
            Some("powershell") | Some("pwsh") => Shell::Powershell,
            _ => {
                if cfg!(windows) {
                    Shell::Powershell
                } else if cfg!(target_os = "macos") {
                    Shell::Zsh
                } else {
                    Shell::Bash
                }
            }
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Shell::Bash => "bash",
            Shell::Zsh => "zsh",
            Shell::Fish => "fish",
            Shell::Powershell => "powershell",
        }
    }

    pub fn completion_ext(self) -> &'static str {
        match self {
            Shell::Bash => "bash",
            Shell::Zsh => "zsh",
            Shell::Fish => "fish",
            Shell::Powershell => "ps1",
        }
    }

    pub fn default_rc_path(self) -> PathBuf {
        let home = home_dir();
        match self {
            Shell::Bash => {
                let bashrc = home.join(".bashrc");
                let profile = home.join(".bash_profile");
                if cfg!(target_os = "macos") && profile.exists() && !bashrc.exists() {
                    profile
                } else {
                    bashrc
                }
            }
            Shell::Zsh => home.join(".zshrc"),
            Shell::Fish => fish_config_dir().join("config.fish"),
            Shell::Powershell => {
                if cfg!(windows) {
                    let docs = std::env::var_os("USERPROFILE")
                        .map(PathBuf::from)
                        .unwrap_or_else(home_dir);
                    docs.join("Documents")
                        .join("PowerShell")
                        .join("Microsoft.PowerShell_profile.ps1")
                } else {
                    home.join(".config")
                        .join("powershell")
                        .join("Microsoft.PowerShell_profile.ps1")
                }
            }
        }
    }
}

pub fn fish_config_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        let xdg = PathBuf::from(xdg);
        if !xdg.as_os_str().is_empty() {
            return xdg.join("fish");
        }
    }
    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let appdata = PathBuf::from(appdata);
        if !appdata.as_os_str().is_empty() {
            return appdata.join("fish");
        }
    }
    home_dir().join(".config").join("fish")
}

pub fn rc_path(explicit: Option<&Path>, configured: Option<&Path>, shell: Shell) -> PathBuf {
    explicit
        .map(Path::to_path_buf)
        .or_else(|| configured.map(Path::to_path_buf))
        .unwrap_or_else(|| shell.default_rc_path())
}

#[derive(Debug, Default, Clone)]
pub struct SetupOptions {
    pub bashrc: Option<PathBuf>,
    pub shell: Option<Shell>,
    pub sudo_wrap: Option<bool>,
    pub completion: bool,
    pub sudoers: bool,
    pub dry_run: bool,
}

#[derive(Debug)]
pub struct SetupError(pub String);

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<ConfigError> for SetupError {
    fn from(e: ConfigError) -> Self {
        SetupError(e.0)
    }
}

pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn powershell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn render_completion_line(config: &Config, shell: Shell) -> String {
    let path = config.completion_path_for(shell.completion_ext());
    let rel = path.strip_prefix(home_dir()).ok();
    match shell {
        Shell::Bash | Shell::Zsh => {
            let quoted = match rel {
                Some(r) => format!("\"$HOME/{}\"", r.display()),
                None => shell_quote(&path.to_string_lossy()),
            };
            format!("if [ -f {quoted} ]; then\n    . {quoted}\nfi\n")
        }
        Shell::Fish => {
            let quoted = match rel {
                Some(r) => format!("\"$HOME/{}\"", r.display()),
                None => shell_quote(&path.to_string_lossy()),
            };
            format!("if test -f {quoted}\n    source {quoted}\nend\n")
        }
        Shell::Powershell => {
            let q = powershell_quote(&path.to_string_lossy().replace('\\', "/"));
            format!("if (Test-Path {q}) {{ . {q} }}\n")
        }
    }
}

pub fn render_block(config: &Config, opts: &SetupOptions, shell: Shell) -> String {
    let sudo_wrap = opts.sudo_wrap.unwrap_or(config.sudo_wrap);
    let mut out = String::new();
    out.push_str(BEGIN);
    out.push('\n');
    out.push_str("# Managed by `pac setup`. Use `pac alias` / `pac config`, then re-run `pac setup`.\n");
    if config.aliases.is_empty() {
        out.push_str("# No aliases configured.\n");
    }
    for (name, target) in &config.aliases {
        match shell {
            Shell::Bash | Shell::Zsh | Shell::Fish => {
                if sudo_wrap {
                    match shell {
                        Shell::Fish => {
                            out.push_str(&format!("function {name}; sudo {target} $argv; end\n"));
                        }
                        _ => out.push_str(&format!("{name}() {{ sudo {target} \"$@\"; }}\n")),
                    }
                } else {
                    out.push_str(&format!("alias {name}={}\n", shell_quote(target)));
                }
            }
            Shell::Powershell => {
                let simple = !target.contains(char::is_whitespace);
                if sudo_wrap {
                    out.push_str(&format!("function {name} {{ sudo {target} @args }}\n"));
                } else if simple {
                    out.push_str(&format!(
                        "Set-Alias -Name {name} -Value {}\n",
                        powershell_quote(target)
                    ));
                } else {
                    out.push_str(&format!("function {name} {{ {target} @args }}\n"));
                }
            }
        }
    }
    if opts.completion {
        out.push_str(&render_completion_line(config, shell));
    }
    out.push_str(END);
    out.push('\n');
    out
}

const SUBCOMMANDS: &str = "install add remove uninstall rm update refresh upgrade full-upgrade \
 dist-upgrade search find show info list ls installed clean autoremove prune \
 files owns check history count optional why stats doctor status aur flatpak \
 self-update chaotic \
 setup alias config completion teardown help";

fn completion_targets(config: &Config) -> Vec<String> {
    let mut targets = vec!["pac".to_string()];
    targets.extend(config.aliases.keys().cloned());
    targets
}

pub fn render_completion(config: &Config, shell: Shell) -> String {
    let targets = completion_targets(config);
    match shell {
        Shell::Bash => render_bash_completion(config, &targets),
        Shell::Zsh => render_zsh_completion(&targets),
        Shell::Fish => render_fish_completion(config, &targets),
        Shell::Powershell => render_powershell_completion(&targets),
    }
}

fn render_bash_completion(config: &Config, targets: &[String]) -> String {
    let registered = targets
        .iter()
        .map(|t| shell_quote(t))
        .collect::<Vec<_>>()
        .join(" ");
    let backend = config.backend.as_str();
    let backend = if backend == "auto" { "pacman" } else { backend };
    format!(
        "# Bash completion for pac, generated by `pac setup`.\n\
         _pac_complete() {{\n\
         \x20   local cur\n\
         \x20   COMPREPLY=()\n\
         \x20   cur=\"${{COMP_WORDS[COMP_CWORD]}}\"\n\
         \x20   local cmds=\"{cmds}\"\n\
         \x20   local opts=\"-y --yes --noconfirm -n --dry-run -q --quiet -v --verbose --aur \\\n\
         \x20     --backend --optional --with-optional --no-optional --needed --asdeps \\\n\
         \x20     --asexplicit --purge --installed --explicit --force --all -h --help -V --version\"\n\
         \x20   if [[ $COMP_CWORD -eq 1 ]]; then\n\
         \x20       COMPREPLY=( $(compgen -W \"$cmds $opts\" -- \"$cur\") )\n\
         \x20       return 0\n\
         \x20   fi\n\
         \x20   case \"${{COMP_WORDS[1]}}\" in\n\
         \x20       install|add|remove|uninstall|rm|show|info|files)\n\
         \x20           COMPREPLY=( $(compgen -W \"$({backend} -Qq 2>/dev/null)\" -- \"$cur\") )\n\
         \x20           ;;\n\
         \x20       search|find)\n\
         \x20           COMPREPLY=( $(compgen -W \"$({backend} -Ssq 2>/dev/null | head -n 2000)\" -- \"$cur\") )\n\
         \x20           ;;\n\
         \x20       alias)\n\
         \x20           COMPREPLY=( $(compgen -W \"list add remove apply\" -- \"$cur\") )\n\
         \x20           ;;\n\
         \x20       config)\n\
         \x20           COMPREPLY=( $(compgen -W \"show path get set\" -- \"$cur\") )\n\
         \x20           ;;\n\
         \x20       setup)\n\
         \x20           COMPREPLY=( $(compgen -W \"--bashrc --shell --sudo-wrap --no-completion --sudoers -n --dry-run\" -- \"$cur\") )\n\
         \x20           ;;\n\
         \x20       history|log)\n\
         \x20           COMPREPLY=( $(compgen -W \"--install --remove --upgrade --grep\" -- \"$cur\") )\n\
         \x20           ;;\n\
         \x20       optional|why|stats|doctor|status)\n\
         \x20           COMPREPLY=()\n\
         \x20           ;;\n\
         \x20       *)\n\
         \x20           COMPREPLY=( $(compgen -W \"$opts\" -- \"$cur\") )\n\
         \x20           ;;\n\
         \x20   esac\n\
         }}\n\
         complete -F _pac_complete {registered}\n",
        cmds = SUBCOMMANDS,
        backend = backend,
        registered = registered
    )
}

fn render_zsh_completion(targets: &[String]) -> String {
    let quoted = targets
        .iter()
        .map(|t| shell_quote(t))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "#compdef {names}\n\
         # Zsh completion for pac, generated by `pac setup`.\n\
         _pac_complete() {{\n\
         \x20   local -a cmds\n\
         \x20   cmds=({cmds})\n\
         \x20   _arguments -C \\\n\
         \x20     '(-h --help)'{{-h,--help}}'show help' \\\n\
         \x20     '(-V --version)'{{-V,--version}}'show version' \\\n\
         \x20     '(-y --yes --noconfirm)'{{-y,--yes,--noconfirm}}'assume yes' \\\n\
         \x20     '(-n --dry-run)'{{-n,--dry-run}}'print command only' \\\n\
         \x20     '--aur[use AUR helper]' \\\n\
         \x20     '--optional[optional deps mode]:mode:(ask never all)' \\\n\
         \x20     '--backend[override backend]:backend:' \\\n\
         \x20     '1:command:($cmds)' \\\n\
         \x20     '*::argument:->args'\n\
         }}\n\
         compdef _pac_complete {registered}\n",
        names = targets.join(" "),
        cmds = SUBCOMMANDS,
        registered = quoted
    )
}

fn render_fish_completion(config: &Config, targets: &[String]) -> String {
    let mut out = String::from("# Fish completion for pac, generated by `pac setup`.\n");
    out.push_str(&format!(
        "set -l pac_commands {}\n",
        SUBCOMMANDS.split_whitespace().collect::<Vec<_>>().join(" ")
    ));
    for target in targets {
        out.push_str(&format!(
            "complete -c {} -f -n '__fish_use_subcommand' -a '$pac_commands'\n",
            target
        ));
        out.push_str(&format!(
            "complete -c {} -s y -l yes -l noconfirm -d 'Assume yes'\n",
            target
        ));
        out.push_str(&format!(
            "complete -c {} -s n -l dry-run -d 'Print command without running'\n",
            target
        ));
        out.push_str(&format!(
            "complete -c {} -l aur -d 'Use configured AUR helper'\n",
            target
        ));
        out.push_str(&format!(
            "complete -c {} -s o -l optional -a 'ask never all' -d 'Optional dependency mode'\n",
            target
        ));
    }
    let backend = if config.backend == "auto" {
        "pacman"
    } else {
        config.backend.as_str()
    };
    out.push_str(&format!(
        "complete -c pac -n '__fish_seen_subcommand_from install add remove uninstall rm show info files' -a '({backend} -Qq 2>/dev/null)'\n"
    ));
    out
}

fn render_powershell_completion(targets: &[String]) -> String {
    let quoted = targets
        .iter()
        .map(|t| powershell_quote(t))
        .collect::<Vec<_>>()
        .join(",");
    let cmds = SUBCOMMANDS
        .split_whitespace()
        .map(powershell_quote)
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "# PowerShell completion for pac, generated by `pac setup`.\n\
         Register-ArgumentCompleter -CommandName {quoted} -ScriptBlock {{\n\
         \x20   param($wordToComplete, $commandAst, $cursorPosition)\n\
         \x20   $pacCommands = @({cmds})\n\
         \x20   $pacCommands | Where-Object {{ $_ -like \"$wordToComplete*\" }} | ForEach-Object {{\n\
         \x20       [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)\n\
         \x20   }}\n\
         }}\n",
        quoted = quoted,
        cmds = cmds
    )
}

/// Replace the managed block in an rc file, or append it if absent.
/// Returns `true` if the file content changed.
pub fn install_block(rcfile: &Path, block: &str) -> Result<bool, SetupError> {
    let existing = match fs::read_to_string(rcfile) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(SetupError(format!(
                "cannot read {}: {e}",
                rcfile.display()
            )))
        }
    };

    let lines: Vec<&str> = existing.lines().collect();
    let begin = lines.iter().position(|l| l.trim() == BEGIN);
    let end = lines.iter().position(|l| l.trim() == END);

    let mut new_lines: Vec<String> = Vec::new();
    match (begin, end) {
        (Some(b), Some(e)) if e >= b => {
            new_lines.extend(lines[..b].iter().map(|s| (*s).to_string()));
            new_lines.extend(block.trim_end_matches('\n').lines().map(str::to_string));
            new_lines.extend(lines[e + 1..].iter().map(|s| (*s).to_string()));
        }
        (Some(_), _) => {
            return Err(SetupError(format!(
                "{} contains a '{BEGIN}' marker without a matching '{END}' marker",
                rcfile.display()
            )))
        }
        (None, Some(_)) => {
            return Err(SetupError(format!(
                "{} contains an orphan '{END}' marker",
                rcfile.display()
            )))
        }
        (None, None) => {
            new_lines.extend(lines.iter().map(|s| (*s).to_string()));
            if !new_lines.is_empty() && !new_lines.last().unwrap().is_empty() {
                new_lines.push(String::new());
            }
            new_lines.extend(block.trim_end_matches('\n').lines().map(str::to_string));
        }
    }

    let mut updated = new_lines.join("\n");
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    if updated == existing {
        return Ok(false);
    }
    if let Some(parent) = rcfile.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| SetupError(format!("cannot create {}: {e}", parent.display())))?;
    }
    fs::write(rcfile, updated)
        .map_err(|e| SetupError(format!("cannot write {}: {e}", rcfile.display())))?;
    Ok(true)
}

pub fn remove_block(rcfile: &Path) -> Result<bool, SetupError> {
    let existing = match fs::read_to_string(rcfile) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => {
            return Err(SetupError(format!(
                "cannot read {}: {e}",
                rcfile.display()
            )))
        }
    };
    let lines: Vec<&str> = existing.lines().collect();
    let (Some(b), Some(e)) = (
        lines.iter().position(|l| l.trim() == BEGIN),
        lines.iter().position(|l| l.trim() == END),
    ) else {
        return Ok(false);
    };
    if e < b {
        return Ok(false);
    }
    let mut kept: Vec<String> = lines[..b]
        .iter()
        .chain(lines[e + 1..].iter())
        .map(|s| (*s).to_string())
        .collect();
    if b > 0 && e + 1 == lines.len() && kept.last().map(String::is_empty).unwrap_or(false) {
        kept.pop();
    }
    let mut updated = kept.join("\n");
    if existing.ends_with('\n') && !updated.is_empty() {
        updated.push('\n');
    }
    if updated == existing {
        return Ok(false);
    }
    fs::write(rcfile, updated)
        .map_err(|e| SetupError(format!("cannot write {}: {e}", rcfile.display())))?;
    Ok(true)
}

pub fn write_completion(config: &Config, shell: Shell) -> Result<PathBuf, SetupError> {
    let path = config.completion_path_for(shell.completion_ext());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| SetupError(format!("cannot create {}: {e}", parent.display())))?;
    }
    fs::write(&path, render_completion(config, shell))
        .map_err(|e| SetupError(format!("cannot write {}: {e}", path.display())))?;
    Ok(path)
}

pub fn is_root() -> bool {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        unsafe { geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

#[cfg(target_os = "linux")]
pub fn in_sudo_secure_path() -> Option<bool> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    Some(STANDARD_SECURE_PATH.split(':').any(|p| Path::new(p) == dir))
}

#[cfg(not(target_os = "linux"))]
pub fn in_sudo_secure_path() -> Option<bool> {
    None
}

#[cfg(target_os = "linux")]
pub fn render_sudoers() -> String {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("/usr/local/bin/pac"));
    let dir = exe.parent().unwrap_or_else(|| Path::new("/usr/local/bin"));
    let dir = dir.to_string_lossy();
    let secure_path = if STANDARD_SECURE_PATH.contains(dir.as_ref()) {
        STANDARD_SECURE_PATH.to_string()
    } else {
        format!("{STANDARD_SECURE_PATH}:{dir}")
    };
    format!(
        "# Generated by `pac setup --sudoers`\n\
         Defaults secure_path=\"{secure_path}\"\n"
    )
}

#[cfg(target_os = "linux")]
pub fn install_sudoers(dry_run: bool) -> Result<(), SetupError> {
    if !is_root() {
        return Err(SetupError(
            "--sudoers requires root (run `sudo pac setup --sudoers`)".into(),
        ));
    }
    let content = render_sudoers();
    if dry_run {
        println!("[pac] would write /etc/sudoers.d/pac:\n{content}");
        return Ok(());
    }
    let tmp = PathBuf::from("/etc/sudoers.d/.pac-tmp");
    fs::write(&tmp, &content)
        .map_err(|e| SetupError(format!("cannot write {}: {e}", tmp.display())))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o440))
        .map_err(|e| SetupError(format!("cannot chmod {}: {e}", tmp.display())))?;

    let check = Command::new("visudo").arg("-cf").arg(&tmp).status();
    match check {
        Ok(s) if s.success() => {}
        _ => {
            let _ = fs::remove_file(&tmp);
            return Err(SetupError(
                "visudo -cf rejected the generated sudoers file".into(),
            ));
        }
    }
    fs::rename(&tmp, "/etc/sudoers.d/pac")
        .map_err(|e| SetupError(format!("cannot install /etc/sudoers.d/pac: {e}")))?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn render_sudoers() -> String {
    String::new()
}

#[cfg(not(target_os = "linux"))]
pub fn install_sudoers(_dry_run: bool) -> Result<(), SetupError> {
    Err(SetupError("--sudoers is only supported on Linux".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn test_config() -> Config {
        let mut cfg = Config::default_at(PathBuf::from("/tmp/pac-test/config.toml"));
        cfg.add_alias("mypkg", "pac --aur").unwrap();
        cfg
    }

    #[test]
    fn block_replacement_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("pac-setup-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let rcfile = dir.join(".bashrc");
        let mut f = fs::File::create(&rcfile).unwrap();
        writeln!(f, "export EDITOR=vim").unwrap();
        let block = render_block(
            &test_config(),
            &SetupOptions {
                completion: false,
                ..Default::default()
            },
            Shell::Bash,
        );
        assert!(install_block(&rcfile, &block).unwrap());
        let first = fs::read_to_string(&rcfile).unwrap();
        assert!(!install_block(&rcfile, &block).unwrap());
        assert_eq!(first, fs::read_to_string(&rcfile).unwrap());
        assert!(first.contains("export EDITOR=vim"));
        assert!(first.contains("alias apt='pac'"));
        assert!(first.contains("alias mypkg='pac --aur'"));

        let renamed = render_block(
            &test_config(),
            &SetupOptions {
                sudo_wrap: Some(true),
                completion: false,
                ..Default::default()
            },
            Shell::Bash,
        );
        assert!(install_block(&rcfile, &renamed).unwrap());
        let second = fs::read_to_string(&rcfile).unwrap();
        assert_eq!(second.matches(BEGIN).count(), 1);
        assert!(second.contains("apt() { sudo pac \"$@\"; }"));
        assert!(!second.contains("alias apt='pac'"));

        assert!(remove_block(&rcfile).unwrap());
        assert!(!remove_block(&rcfile).unwrap());
        assert_eq!(fs::read_to_string(&rcfile).unwrap(), "export EDITOR=vim\n");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn completion_for_every_shell_registers_aliases() {
        for shell in [Shell::Bash, Shell::Zsh, Shell::Fish, Shell::Powershell] {
            let script = render_completion(&test_config(), shell);
            assert!(script.contains("pac"), "{shell:?}");
            assert!(script.contains("apt"), "{shell:?}");
            assert!(script.contains("mypkg"), "{shell:?}");
        }
    }

    #[test]
    fn shell_rc_paths_and_blocks() {
        assert!(Shell::Bash.default_rc_path().ends_with(".bashrc"));
        assert!(Shell::Zsh.default_rc_path().ends_with(".zshrc"));
        assert!(Shell::Fish.default_rc_path().ends_with("config.fish"));
        assert!(Shell::Powershell
            .default_rc_path()
            .ends_with("Microsoft.PowerShell_profile.ps1"));

        let cfg = test_config();
        let fish = render_block(&cfg, &SetupOptions::default(), Shell::Fish);
        assert!(fish.contains("alias apt='pac'"));
        let pwsh = render_block(&cfg, &SetupOptions::default(), Shell::Powershell);
        assert!(pwsh.contains("Set-Alias -Name apt -Value 'pac'"));
        let pwsh_sudo = render_block(
            &cfg,
            &SetupOptions {
                sudo_wrap: Some(true),
                ..Default::default()
            },
            Shell::Powershell,
        );
        assert!(pwsh_sudo.contains("function apt { sudo pac @args }"));
    }

    #[test]
    fn shell_quote_escapes_single_quotes() {
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
    }
}
