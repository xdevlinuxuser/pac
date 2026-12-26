use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Harness {
    root: PathBuf,
    home: PathBuf,
    config_dir: PathBuf,
    log: PathBuf,
    fake_pacman: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("pac-it-{}-{}", std::process::id(), n));
        let home = root.join("home");
        let config_dir = root.join("xdg").join("pac");
        let log = root.join("pacman.log");
        let fake_pacman = root.join("fake-pacman");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&config_dir).unwrap();

        let script = r#"#!/usr/bin/env bash
printf '%s\n' "$*" >> "$FAKE_PACMAN_LOG"
first="${1:-}"
case "$first" in
  -Si)
    pkg="${2:-}"
    printf 'Name            : %s\nOptional Deps   : libxss: X11 library [installed]\n' "$pkg"
    printf '                  gtk3: GTK+3 library\n                  libpulse: PulseAudio library\n'
    exit 0 ;;
  -Qi)
    pkg="${2:-}"
    if [ -n "$pkg" ]; then
      printf 'Name            : %s\nRequired By     : foo, bar\n' "$pkg"
    else
      printf 'Name            : bash\nInstalled Size  : 6.40 MiB\n\nName            : vim\nInstalled Size  : 2.10 MiB\n'
    fi
    exit 0 ;;
  -Qq) printf 'foo\nbar\nlibxss\n'; exit 0 ;;
  -Qqe) printf 'foo\n'; exit 0 ;;
  -Q) printf 'foo\nbar\n'; exit 0 ;;
  -Qtdq)
    if [ "${FAKE_NO_ORPHANS:-0}" = "1" ]; then exit 1; fi
    printf 'orphan1\norphan2\n'; exit 0 ;;
esac
printf 'FAKE PACMAN: %s\n' "$*"
"#;
        fs::write(&fake_pacman, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake_pacman, fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self {
            root,
            home,
            config_dir,
            log,
            fake_pacman,
        }
    }

    fn pac(&self, args: &[&str]) -> Output {
        self.pac_with_env(args, &[])
    }

    fn pac_with_env(&self, args: &[&str], extra: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pac"));
        cmd.args(args)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.config_dir.parent().unwrap())
            .env("PAC_PACMAN_BIN", &self.fake_pacman)
            .env("FAKE_PACMAN_LOG", &self.log)
            .env("PAC_NO_AUTO_SUDO", "1");
        for (k, v) in extra {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }

    /// Run without the test's PAC_PACMAN_BIN override so `--backend` / config
    /// selection is exercised.
    fn pac_backend(&self, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pac"));
        cmd.args(args)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.config_dir.parent().unwrap())
            .env_remove("PAC_PACMAN_BIN")
            .env("FAKE_PACMAN_LOG", &self.log)
            .env("PAC_NO_AUTO_SUDO", "1");
        cmd.output().unwrap()
    }

    fn pacman_log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn stdout(&self, output: &Output) -> String {
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn stderr(&self, output: &Output) -> String {
        String::from_utf8_lossy(&output.stderr).into_owned()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn dry_run_prints_command_without_running_it() {
    let h = Harness::new();
    let out = h.pac(&["--dry-run", "install", "-y", "firefox"]);
    assert!(out.status.success());
    let printed = h.stdout(&out);
    assert!(printed.contains("fake-pacman"), "{printed}");
    assert!(
        printed.trim().ends_with("-S --noconfirm firefox"),
        "{printed}"
    );
    assert!(h.pacman_log().is_empty());
}

#[test]
fn install_and_remove_invoke_pacman_with_mapped_flags() {
    let h = Harness::new();
    let out = h.pac(&["install", "--needed", "vim", "git"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    assert!(h.stdout(&out).contains("FAKE PACMAN: -S --needed vim git"));

    let out = h.pac(&["remove", "--purge", "-y", "vim"]);
    assert!(out.status.success());
    assert_eq!(
        h.pacman_log().lines().nth(1).unwrap(),
        "-R -n -s --noconfirm vim"
    );
}

#[test]
fn autoremove_computes_orphans_and_removes_them() {
    let h = Harness::new();
    let out = h.pac(&["autoremove", "-y"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    let log = h.pacman_log();
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines, ["-Qtdq", "-Rns --noconfirm orphan1 orphan2"]);
}

#[test]
fn autoremove_with_no_orphans_is_a_noop() {
    let h = Harness::new();
    let out = h.pac_with_env(&["autoremove"], &[("FAKE_NO_ORPHANS", "1")]);
    assert!(out.status.success());
    assert_eq!(h.stdout(&out).trim(), "No orphan packages to remove.");
    assert_eq!(h.pacman_log().trim(), "-Qtdq");
}

#[test]
fn count_returns_installed_package_count() {
    let h = Harness::new();
    let out = h.pac(&["count"]);
    assert!(out.status.success());
    assert_eq!(h.stdout(&out).trim(), "2");
}

#[test]
fn history_reads_configured_log() {
    let h = Harness::new();
    let custom_log = h.root.join("custom-pacman.log");
    fs::write(
        &custom_log,
        "[2026-01-01] one\n[2026-01-02] two\n[2026-01-03] three\n",
    )
    .unwrap();
    let log_str = custom_log.to_string_lossy().into_owned();
    let out = h.pac_with_env(&["history", "2"], &[("PAC_LOG", &log_str)]);
    assert!(out.status.success());
    assert_eq!(
        h.stdout(&out).trim(),
        "[2026-01-02] two\n[2026-01-03] three"
    );
}

#[test]
fn setup_alias_and_teardown_lifecycle() {
    let h = Harness::new();
    let bashrc = h.home.join(".bashrc");
    fs::write(&bashrc, "export EDITOR=vim\n").unwrap();
    let bashrc_str = bashrc.to_string_lossy().into_owned();

    let out = h.pac(&["setup", "--bashrc", &bashrc_str, "--no-completion"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    let content = fs::read_to_string(&bashrc).unwrap();
    assert!(content.contains("export EDITOR=vim"));
    assert!(content.contains("alias apt='pac'"));
    assert!(content.contains("alias apt-get='pac'"));

    let out = h.pac(&["alias", "add", "aur", "pac --aur"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    assert!(fs::read_to_string(&bashrc)
        .unwrap()
        .contains("alias aur='pac --aur'"));
    assert!(fs::read_to_string(h.config_dir.join("config.toml"))
        .unwrap()
        .contains("aur = \"pac --aur\""));

    let out = h.pac(&["config", "set", "sudo_wrap", "true"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    let content = fs::read_to_string(&bashrc).unwrap();
    assert!(content.contains("apt() { sudo pac \"$@\"; }"));
    assert!(!content.contains("alias apt='pac'"));

    // Generated shell snippets must be valid bash.
    let check = Command::new("bash")
        .arg("-n")
        .arg(&bashrc)
        .status()
        .unwrap();
    assert!(check.success());

    let out = h.pac(&["alias", "remove", "aur"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    assert!(!fs::read_to_string(&bashrc).unwrap().contains("alias aur="));

    let out = h.pac(&["teardown", "--bashrc", &bashrc_str]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    assert_eq!(fs::read_to_string(&bashrc).unwrap(), "export EDITOR=vim\n");
}

#[test]
fn completion_is_valid_bash_and_registers_aliases() {
    let h = Harness::new();
    let out = h.pac(&["completion"]);
    assert!(out.status.success());
    let script = h.stdout(&out);
    assert!(script.contains("complete -F _pac_complete"));
    assert!(script.contains("'apt'"));
    use std::io::Write;
    let mut child = Command::new("bash")
        .arg("-n")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
fn bashrc_block_can_be_sourced() {
    let h = Harness::new();
    let bashrc = h.home.join(".bashrc");
    let bashrc_str = bashrc.to_string_lossy().into_owned();
    assert!(h.pac(&["setup", "--bashrc", &bashrc_str]).status.success());
    let out = Command::new("bash")
        .args(["--norc", "-c"])
        .arg(format!(
            "source {bashrc_str} && alias apt && complete -p pac"
        ))
        .env("HOME", &h.home)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("alias apt='pac'"));
    assert!(stdout.contains("complete -F _pac_complete pac"));
}

#[test]
fn unknown_commands_and_missing_targets_fail_with_usage_errors() {
    let h = Harness::new();
    assert_eq!(h.pac(&["install"]).status.code(), Some(1));
    assert_eq!(h.pac(&["frobnicate"]).status.code(), Some(1));
    assert!(h
        .stderr(&h.pac(&["alias", "add", "sudo"]))
        .contains("reserved"));
}

fn non_root_unix() -> bool {
    if !cfg!(unix) {
        return false;
    }
    let uid = Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    uid != 0
}

#[test]
fn backend_overrides_translate_and_elevate_appropriately() {
    let h = Harness::new();
    let bin_dir = h.root.join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let apt = bin_dir.join("apt");
    let brew = bin_dir.join("brew");
    for script in [&apt, &brew] {
        fs::write(
            script,
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$FAKE_PACMAN_LOG\"\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(script, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let apt_s = apt.to_string_lossy().into_owned();
    let brew_s = brew.to_string_lossy().into_owned();

    let out = h.pac_backend(&["--backend", &apt_s, "-y", "install", "vim"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    assert_eq!(h.pacman_log().trim(), "-y install vim");

    let out = h.pac_backend(&["--backend", &brew_s, "install", "jq"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    let log = h.pacman_log();
    let lines: Vec<&str> = log.lines().collect();
    assert!(lines.contains(&"install jq"), "{lines:?}");

    // Dry-run with elevation enabled: apt needs root, brew does not.
    let dry = |backend: &str, extra: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pac"));
        cmd.args(["--dry-run", "--backend", backend])
            .args(extra)
            .env("HOME", &h.home)
            .env("XDG_CONFIG_HOME", h.config_dir.parent().unwrap())
            .env_remove("PAC_PACMAN_BIN")
            .env_remove("PAC_NO_AUTO_SUDO")
            .env("PAC_SUDO_BIN", "sudo")
            .output()
            .unwrap()
    };
    let printed = h.stdout(&dry(&apt_s, &["upgrade", "-y"]));
    assert!(printed.contains("-y upgrade"), "{printed}");
    assert_eq!(printed.contains("sudo "), non_root_unix(), "{printed}");

    let printed = h.stdout(&dry(&brew_s, &["upgrade"]));
    assert!(!printed.contains("sudo "), "{printed}");
    assert!(printed.trim().ends_with("upgrade"), "{printed}");
}

#[test]
fn setup_supports_zsh_fish_and_powershell() {
    let h = Harness::new();
    for (shell, expected) in [
        ("zsh", "alias apt='pac'"),
        ("fish", "alias apt='pac'"),
        ("powershell", "Set-Alias -Name apt -Value 'pac'"),
    ] {
        let out = h.pac(&[
            "setup",
            "--shell",
            shell,
            "--bashrc",
            &h.root.join(format!("rc-{shell}")).to_string_lossy(),
        ]);
        assert!(out.status.success(), "{shell}: {}", h.stderr(&out));
        let rc = fs::read_to_string(h.root.join(format!("rc-{shell}"))).unwrap();
        assert!(rc.contains(expected), "{shell}: {rc}");
        assert!(rc.contains("# >>> pac setup >>>"));
        let comp = h.pac(&["--shell", shell, "completion"]);
        let text = h.stdout(&comp);
        assert!(text.contains("pac"), "{shell}");
        assert!(text.contains("apt"), "{shell}");
    }
}

#[test]
fn status_reports_detected_backend_and_shell() {
    let h = Harness::new();
    let out = h.pac(&["status"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    let text = h.stdout(&out);
    assert!(text.contains("Backend: pacman"), "{text}");
    assert!(text.contains("Shell: bash"), "{text}");
    assert!(text.contains("Optional deps: ask"), "{text}");
}

#[test]
fn optional_deps_can_be_included_or_skipped_on_install() {
    let h = Harness::new();
    let out = h.pac(&["--optional", "all", "install", "firefox"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    assert!(
        h.stdout(&out)
            .contains("FAKE PACMAN: -S firefox gtk3 libpulse"),
        "{}",
        h.stdout(&out)
    );
    // `-Qq` identified libxss as already installed and skipped it.
    let log = h.pacman_log();
    assert!(log.contains("-Si firefox"), "{log}");
    assert!(log.contains("-Qq"), "{log}");

    let h2 = Harness::new();
    let out = h2.pac(&["--no-optional", "install", "firefox"]);
    assert!(out.status.success(), "{}", h2.stderr(&out));
    assert_eq!(h2.stdout(&out).trim(), "FAKE PACMAN: -S firefox");
    assert_eq!(h2.pacman_log().trim(), "-S firefox");

    let h3 = Harness::new();
    let out = h3.pac(&["install", "-y", "firefox"]);
    assert!(out.status.success(), "{}", h3.stderr(&out));
    assert_eq!(h3.pacman_log().trim(), "-S --noconfirm firefox");
}

#[test]
fn config_controls_optional_deps_mode() {
    let h = Harness::new();
    let out = h.pac(&["config", "set", "optional_deps", "all"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    assert_eq!(
        h.stdout(&h.pac(&["config", "get", "optional_deps"])).trim(),
        "all"
    );

    let out = h.pac(&["install", "firefox"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    assert!(
        h.stdout(&out).contains("gtk3 libpulse"),
        "{}",
        h.stdout(&out)
    );

    let out = h.pac(&["config", "set", "optional_deps", "bogus"]);
    assert!(!out.status.success());
    assert!(h.stderr(&out).contains("optional_deps must be"));
}

#[test]
fn optional_and_why_commands_report_dependencies() {
    let h = Harness::new();
    let out = h.pac(&["optional", "firefox"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    let text = h.stdout(&out);
    assert!(text.contains("libxss"), "{text}");
    assert!(text.contains("[installed]"), "{text}");
    assert!(text.contains("gtk3: GTK+3 library"), "{text}");

    let out = h.pac(&["why", "vim"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    let text = h.stdout(&out);
    assert!(text.contains("Packages depending on vim:"), "{text}");
    assert!(text.contains("foo"), "{text}");
    assert!(text.contains("bar"), "{text}");
}

#[test]
fn history_filters_and_stats_and_doctor_work() {
    let h = Harness::new();
    let custom_log = h.root.join("mixed.log");
    fs::write(
        &custom_log,
        "[2026-01-01] [ALPM] installed vim (9.0)\n\
         [2026-01-02] [ALPM] upgraded firefox (144.0-1 -> 145.0-1)\n\
         [2026-01-03] [ALPM] removed oldpkg (1.0-1)\n\
         [2026-01-04] [ALPM] installed jq (1.7)\n",
    )
    .unwrap();
    let log_str = custom_log.to_string_lossy().into_owned();

    let out = h.pac_with_env(
        &["history", "--install", "--grep", "jq"],
        &[("PAC_LOG", &log_str)],
    );
    assert!(out.status.success(), "{}", h.stderr(&out));
    assert_eq!(
        h.stdout(&out).trim(),
        "[2026-01-04] [ALPM] installed jq (1.7)"
    );

    let out = h.pac_with_env(&["history", "--remove"], &[("PAC_LOG", &log_str)]);
    assert_eq!(
        h.stdout(&out).trim(),
        "[2026-01-03] [ALPM] removed oldpkg (1.0-1)"
    );

    let out = h.pac(&["stats"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    let text = h.stdout(&out);
    assert!(text.contains("Installed packages: 3"), "{text}");
    assert!(text.contains("Explicitly installed: 1"), "{text}");
    assert!(text.contains("Orphans: 2"), "{text}");
    assert!(text.contains("Largest installed packages:"), "{text}");
    assert!(text.contains("bash") && text.contains("vim"), "{text}");

    let out = h.pac(&["doctor"]);
    assert!(out.status.success(), "{}", h.stderr(&out));
    let text = h.stdout(&out);
    assert!(text.contains("[ok]   OS / backend"), "{text}");
    assert!(
        text.contains("Optional dependency prompts: supported"),
        "{text}"
    );
}

#[cfg(unix)]
fn aur_failure_fixture(h: &Harness) -> (String, String) {
    use std::os::unix::fs::PermissionsExt;
    let bin = h.root.join("aur-bin");
    fs::create_dir_all(&bin).unwrap();
    let pacman = r#"#!/usr/bin/env bash
printf '%s\n' "$*" >> "$FAKE_PACMAN_LOG"
case "$*" in
  *missingpkg*) echo "error: target not found: missingpkg" >&2; exit 1 ;;
esac
exit 0
"#;
    fs::write(bin.join("pacman"), pacman).unwrap();
    fs::write(bin.join("git"), "#!/usr/bin/env bash\nexit 0\n").unwrap();
    fs::write(
        bin.join("makepkg"),
        "#!/usr/bin/env bash\necho \"MAKEPKG: $*\" >> \"$FAKE_PACMAN_LOG\"\nexit 0\n",
    )
    .unwrap();
    for name in ["pacman", "git", "makepkg"] {
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    (bin.join("pacman").to_string_lossy().into_owned(), path)
}

#[cfg(unix)]
#[test]
fn install_falls_back_to_aur_when_package_is_not_in_repos() {
    let h = Harness::new();
    let (pacman_bin, path) = aur_failure_fixture(&h);
    let out = h.pac_with_env(
        &["install", "missingpkg"],
        &[("PATH", &path), ("PAC_PACMAN_BIN", &pacman_bin)],
    );
    assert!(out.status.success(), "{}", h.stderr(&out));
    let stdout = h.stdout(&out);
    assert!(
        stdout.contains("not found in the configured repositories"),
        "{stdout}"
    );
    assert!(stdout.contains("trying the AUR"), "{stdout}");
    assert!(stdout.contains("Installed missingpkg from AUR"), "{stdout}");
    assert!(
        h.pacman_log().contains("MAKEPKG: -si"),
        "{}",
        h.pacman_log()
    );
}

#[cfg(unix)]
#[test]
fn no_aur_flag_disables_aur_fallback() {
    let h = Harness::new();
    let (pacman_bin, path) = aur_failure_fixture(&h);
    let out = h.pac_with_env(
        &["--no-aur", "install", "missingpkg"],
        &[("PATH", &path), ("PAC_PACMAN_BIN", &pacman_bin)],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(!h.pacman_log().contains("MAKEPKG"), "{}", h.pacman_log());
    assert!(
        h.stderr(&out).contains("install failed"),
        "{}",
        h.stderr(&out)
    );
}
