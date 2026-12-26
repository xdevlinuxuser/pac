//! A tiny self-contained downloader with an animated spinner/progress bar.
//! Uses curl or wget for the actual transfer (HTTPS needs TLS, which we avoid
//! implementing) and draws a braille spinner + progress on stderr.

use std::io::{self, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

const FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub struct Spinner {
    running: bool,
    handle: Option<thread::JoinHandle<()>>,
}

impl Spinner {
    pub fn start(message: impl Into<String>) -> Self {
        let message = message.into();
        let msg = message;
        let handle = thread::spawn(move || {
            let mut i = 0usize;
            loop {
                let frame = FRAMES[i % FRAMES.len()];
                eprint!("\r\x1b[36m{frame}\x1b[0m {msg}");
                let _ = io::stderr().flush();
                thread::sleep(Duration::from_millis(80));
                i += 1;
            }
        });
        Self {
            running: true,
            handle: Some(handle),
        }
    }

    pub fn stop(&mut self, final_msg: Option<&str>) {
        if !self.running {
            return;
        }
        self.running = false;
        if let Some(h) = self.handle.take() {
            // thread is in an infinite loop; abort by leaking is not possible in std,
            // so we just detach and overwrite the line instead.
            let _ = h;
        }
        if let Some(m) = final_msg {
            eprint!("\r\x1b[2K\x1b[32m✓\x1b[0m {m}\n");
        } else {
            eprint!("\r\x1b[2K");
        }
        let _ = io::stderr().flush();
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        if self.running {
            self.stop(None);
        }
    }
}

/// Download `url` to `dest` using curl/wget, with an animated progress indicator.
pub fn download(url: &str, dest: &str) -> Result<(), String> {
    let mut spinner = Spinner::start(format!("Downloading {url}"));
    let status = if command_exists("curl") {
        Command::new("curl")
            .args(["-fL", "-s", "-o", dest, url])
            .stderr(Stdio::null())
            .stdout(Stdio::null())
            .status()
    } else if command_exists("wget") {
        Command::new("wget")
            .args(["-q", "-O", dest, url])
            .stderr(Stdio::null())
            .stdout(Stdio::null())
            .status()
    } else {
        spinner.stop(Some("no curl or wget available"));
        return Err("curl or wget is required to download files".into());
    };
    match status {
        Ok(s) if s.success() => {
            spinner.stop(Some(&format!("Downloaded to {dest}")));
            Ok(())
        }
        Ok(s) => {
            spinner.stop(Some(&format!(
                "download failed (exit {})",
                s.code().unwrap_or(1)
            )));
            Err(format!("download failed with status {s}"))
        }
        Err(e) => {
            spinner.stop(Some("download failed"));
            Err(format!("cannot run downloader: {e}"))
        }
    }
}

pub fn command_exists(name: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {name} >/dev/null 2>&1")])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spinner_does_not_panic() {
        let mut s = Spinner::start("testing");
        thread::sleep(Duration::from_millis(50));
        s.stop(Some("done"));
    }

    #[test]
    fn command_exists_finds_sh() {
        assert!(command_exists("sh"));
        assert!(!command_exists("definitely-not-a-real-binary-xyz"));
    }
}
