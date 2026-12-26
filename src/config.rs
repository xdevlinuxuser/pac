//! Persistent configuration stored as a small, hand-parsed TOML subset.
//!
//! Keeping zero dependencies means `cargo build` works offline on any Arch
//! machine with just the base rust toolchain.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Config {
    pub backend: String,
    pub aur_helper: String,
    /// How to handle optional dependencies on `install`: ask | never | all.
    pub optional_deps: String,
    pub sudo_wrap: bool,
    pub bashrc: Option<PathBuf>,
    pub shell: Option<String>,
    pub aliases: BTreeMap<String, String>,
    pub path: PathBuf,
}

#[derive(Debug)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl Config {
    pub fn default_aliases() -> BTreeMap<String, String> {
        let mut aliases = BTreeMap::new();
        aliases.insert("apt".into(), "pac".into());
        aliases.insert("apt-get".into(), "pac".into());
        aliases
    }

    pub fn default_at(path: PathBuf) -> Self {
        Self {
            backend: "auto".into(),
            aur_helper: "auto".into(),
            optional_deps: "ask".into(),
            sudo_wrap: false,
            bashrc: None,
            shell: None,
            aliases: Self::default_aliases(),
            path,
        }
    }

    pub fn config_dir() -> PathBuf {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            let xdg = PathBuf::from(xdg);
            if !xdg.as_os_str().is_empty() {
                return xdg.join("pac");
            }
        }
        #[cfg(windows)]
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let appdata = PathBuf::from(appdata);
            if !appdata.as_os_str().is_empty() {
                return appdata.join("pac");
            }
        }
        home_dir().join(".config").join("pac")
    }

    pub fn default_path() -> PathBuf {
        Self::config_dir().join("config.toml")
    }

    pub fn load() -> Result<Self, ConfigError> {
        let path = Self::default_path();
        Self::load_from(&path)
    }

    pub fn load_from(path: &Path) -> Result<Self, ConfigError> {
        let mut config = Self::default_at(path.to_path_buf());
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(config),
            Err(e) => return Err(ConfigError(format!("cannot read {}: {e}", path.display()))),
        };
        parse_into(&text, &mut config)?;
        Ok(config)
    }

    pub fn save(&self) -> Result<(), ConfigError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| ConfigError(format!("cannot create {}: {e}", parent.display())))?;
        }
        fs::write(&self.path, self.serialize())
            .map_err(|e| ConfigError(format!("cannot write {}: {e}", self.path.display())))
    }

    pub fn serialize(&self) -> String {
        let mut out = String::from("# Managed by `pac config` / `pac alias`\n");
        out.push_str(&format!("backend = {}\n", toml_string(&self.backend)));
        out.push_str(&format!("aur_helper = {}\n", toml_string(&self.aur_helper)));
        out.push_str(&format!(
            "optional_deps = {}\n",
            toml_string(&self.optional_deps)
        ));
        out.push_str(&format!("sudo_wrap = {}\n", self.sudo_wrap));
        if let Some(bashrc) = &self.bashrc {
            out.push_str(&format!(
                "bashrc = {}\n",
                toml_string(&bashrc.to_string_lossy())
            ));
        }
        if let Some(shell) = &self.shell {
            out.push_str(&format!("shell = {}\n", toml_string(shell)));
        }
        out.push_str("\n[aliases]\n");
        for (name, target) in &self.aliases {
            out.push_str(&format!("{} = {}\n", toml_key(name), toml_string(target)));
        }
        out
    }

    pub fn completion_path_for(&self, ext: &str) -> PathBuf {
        self.path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!("completion.{ext}"))
    }

    pub fn get(&self, key: &str) -> Option<String> {
        match key {
            "backend" => Some(self.backend.clone()),
            "aur_helper" => Some(self.aur_helper.clone()),
            "optional_deps" => Some(self.optional_deps.clone()),
            "sudo_wrap" => Some(self.sudo_wrap.to_string()),
            "bashrc" => Some(
                self.bashrc
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| home_dir().join(".bashrc").display().to_string()),
            ),
            "shell" => Some(self.shell.clone().unwrap_or_else(|| "auto".into())),
            _ => None,
        }
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<(), ConfigError> {
        match key {
            "backend" => {
                validate_command_name(value)?;
                self.backend = value.into();
            }
            "aur_helper" => match value {
                "auto" | "paru" | "yay" | "none" => self.aur_helper = value.into(),
                _ => {
                    return Err(ConfigError(
                        "aur_helper must be one of: auto, paru, yay, none".into(),
                    ))
                }
            },
            "optional_deps" => match value {
                "ask" | "never" | "all" => self.optional_deps = value.into(),
                _ => {
                    return Err(ConfigError(
                        "optional_deps must be one of: ask, never, all".into(),
                    ))
                }
            },
            "sudo_wrap" => match value {
                "true" | "yes" | "1" => self.sudo_wrap = true,
                "false" | "no" | "0" => self.sudo_wrap = false,
                _ => return Err(ConfigError("sudo_wrap must be true or false".into())),
            },
            "bashrc" => {
                self.bashrc = if value.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(value))
                };
            }
            "shell" => match value {
                "auto" | "" => self.shell = None,
                "bash" | "zsh" | "fish" | "powershell" | "pwsh" => {
                    self.shell = Some(if value == "pwsh" { "powershell" } else { value }.into());
                }
                _ => {
                    return Err(ConfigError(
                        "shell must be one of: auto, bash, zsh, fish, powershell".into(),
                    ))
                }
            },
            _ => {
                return Err(ConfigError(format!(
                    "unknown setting '{key}' (valid: backend, aur_helper, optional_deps, sudo_wrap, bashrc, shell)"
                )))
            }
        }
        Ok(())
    }

    pub fn add_alias(&mut self, name: &str, target: &str) -> Result<bool, ConfigError> {
        validate_alias_name(name)?;
        if target.trim().is_empty() {
            return Err(ConfigError("alias target cannot be empty".into()));
        }
        Ok(self.aliases.insert(name.into(), target.into()).is_some())
    }

    pub fn remove_alias(&mut self, name: &str) -> Result<bool, ConfigError> {
        Ok(self.aliases.remove(name).is_some())
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|h| !h.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn validate_alias_name(name: &str) -> Result<(), ConfigError> {
    let mut chars = name.chars();
    let first = chars.next();
    let valid_ident = matches!(first, Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !valid_ident {
        return Err(ConfigError(format!(
            "invalid alias name '{name}': use letters, digits, '_' or '-', starting with a letter"
        )));
    }
    const RESERVED: &[&str] = &[
        "sudo", "pac", "pacman", "cd", "exit", "alias", "unalias", "export", "source", "exec",
        "eval", "set", "unset", "trap", "return", "break", "continue", "shift", "read", "printf",
        "echo", "test", "true", "false",
    ];
    if RESERVED.contains(&name) {
        return Err(ConfigError(format!(
            "'{name}' is reserved; choose a different alias name"
        )));
    }
    Ok(())
}

pub fn validate_command_name(name: &str) -> Result<(), ConfigError> {
    if name.is_empty()
        || name
            .chars()
            .any(|c| c.is_whitespace() || c == '/' || c == ';' || c == '&' || c == '|')
    {
        return Err(ConfigError(format!("invalid command name '{name}'")));
    }
    Ok(())
}

fn parse_into(text: &str, config: &mut Config) -> Result<(), ConfigError> {
    let mut section = String::from("settings");
    for (i, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(inner) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = inner.trim().to_string();
            match section.as_str() {
                "settings" | "aliases" => {}
                other => {
                    return Err(ConfigError(format!(
                        "unknown section [{other}] on line {}",
                        i + 1
                    )))
                }
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(ConfigError(format!(
                "expected key = value on line {}",
                i + 1
            )));
        };
        let key = parse_key(key.trim())
            .ok_or_else(|| ConfigError(format!("invalid key on line {}: {}", i + 1, key.trim())))?;
        let value = parse_value(value.trim())
            .ok_or_else(|| ConfigError(format!("invalid value on line {}", i + 1)))?;
        match section.as_str() {
            "settings" => config
                .set(&key, &value)
                .map_err(|e| ConfigError(format!("line {}: {e}", i + 1)))?,
            "aliases" => {
                validate_alias_name(&key)
                    .map_err(|e| ConfigError(format!("line {}: {e}", i + 1)))?;
                config.aliases.insert(key, value);
            }
            _ => unreachable!(),
        }
    }
    Ok(())
}

fn parse_key(input: &str) -> Option<String> {
    if let Some(inner) = input.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        if inner
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
            && !inner.is_empty()
        {
            return Some(inner.to_string());
        }
        return None;
    }
    if !input.is_empty()
        && input
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
    {
        return Some(input.to_string());
    }
    None
}

fn parse_value(input: &str) -> Option<String> {
    if let Some(inner) = input.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next()? {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    _ => return None,
                }
            } else {
                out.push(c);
            }
        }
        return Some(out);
    }
    if !input.is_empty()
        && (matches!(input, "true" | "false" | "auto" | "paru" | "yay" | "none")
            || input
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)))
    {
        return Some(input.to_string());
    }
    None
}

fn toml_string(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn toml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
    {
        key.to_string()
    } else {
        toml_string(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_config() {
        let mut cfg = Config::default_at(PathBuf::from("/tmp/pac/config.toml"));
        cfg.set("backend", "apt").unwrap();
        cfg.set("aur_helper", "paru").unwrap();
        cfg.set("sudo_wrap", "true").unwrap();
        cfg.set("shell", "zsh").unwrap();
        cfg.set("bashrc", "/tmp/custom.zshrc").unwrap();
        cfg.add_alias("p", "pac --aur").unwrap();
        let text = cfg.serialize();
        let parsed = parse(&text);
        assert_eq!(parsed.backend, "apt");
        assert_eq!(parsed.shell.as_deref(), Some("zsh"));
        assert_eq!(parsed.bashrc, Some(PathBuf::from("/tmp/custom.zshrc")));
        assert_eq!(parsed.aur_helper, "paru");
        assert!(parsed.sudo_wrap);
        assert_eq!(
            parsed.aliases.get("p").map(String::as_str),
            Some("pac --aur")
        );
        assert_eq!(parsed.aliases.get("apt").map(String::as_str), Some("pac"));
    }

    fn parse(text: &str) -> Config {
        let mut cfg = Config::default_at(PathBuf::from("/tmp/pac/config.toml"));
        parse_into(text, &mut cfg).unwrap();
        cfg
    }

    #[test]
    fn rejects_bad_alias_names() {
        assert!(validate_alias_name("sudo").is_err());
        assert!(validate_alias_name("1bad").is_err());
        assert!(validate_alias_name("bad name").is_err());
        assert!(validate_alias_name("my-pkg").is_ok());
        assert!(validate_alias_name("_pkg").is_ok());
    }

    #[test]
    fn reports_line_numbers() {
        let err = parse_into(
            "backend = \"pacman\"\n[aliases]\n123bad = \"pac\"\n",
            &mut Config::default_at(PathBuf::from("c")),
        )
        .unwrap_err();
        assert!(err.0.contains("line 3"), "{}", err.0);
    }
}
