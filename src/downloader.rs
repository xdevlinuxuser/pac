//! A tiny self-contained downloader with an animated spinner/progress bar.
//! Uses curl or wget for the actual transfer (HTTPS needs TLS, which we avoid
//! implementing) and draws a braille spinner + progress on stderr.

use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Serializes terminal writes (spinner frames and child output) so one stream
/// never overwrites the middle of a line written by the other.
static TERMINAL: Mutex<()> = Mutex::new(());

/// Timestamp (millis since START) of the last child-output write. The spinner
/// suppresses its frames when output is flowing so real-time logs stay clean.
static LAST_OUTPUT: AtomicU64 = AtomicU64::new(0);

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

pub struct Spinner {
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
    finished: bool,
    interactive: bool,
}

impl Spinner {
    pub fn start(message: impl Into<String>) -> Self {
        let message = message.into();
        let interactive = io::stderr().is_terminal();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let msg = message;
        let handle = if interactive {
            Some(thread::spawn(move || {
                let mut i = 0usize;
                while !flag.load(Ordering::Relaxed) {
                    let last = LAST_OUTPUT.load(Ordering::Relaxed);
                    let now = START.get_or_init(Instant::now).elapsed().as_millis() as u64;
                    let silent_for = now.saturating_sub(last);
                    if silent_for >= 400 {
                        let frame = FRAMES[i % FRAMES.len()];
                        {
                            let _guard = TERMINAL.lock();
                            eprint!("\r\x1b[36m{frame}\x1b[0m {msg}");
                            let _ = io::stderr().flush();
                        }
                        i += 1;
                    }
                    thread::sleep(Duration::from_millis(200));
                }
            }))
        } else {
            None
        };
        Self {
            stop,
            handle,
            finished: false,
            interactive,
        }
    }

    pub fn stop(&mut self, final_msg: Option<&str>) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        if self.interactive {
            let _guard = TERMINAL.lock();
            match final_msg {
                Some(m) => eprint!("\r\x1b[2K\x1b[32m✓\x1b[0m {m}\n"),
                None => eprint!("\r\x1b[2K"),
            }
            let _ = io::stderr().flush();
        } else if let Some(m) = final_msg {
            eprintln!("✓ {m}");
        }
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        if !self.finished {
            self.stop(None);
        }
    }
}

/// Run a command while streaming its stdout/stderr to the terminal and drawing
/// `verb` with a spinner. Child output is relayed line-by-line under the same
/// terminal lock the spinner uses, so progress lines never land mid-frame.
pub fn run_streaming(mut cmd: Command, verb: &str) -> Result<i32, String> {
    let mut spinner = Spinner::start(verb);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            spinner.stop(Some("failed to start"));
            return Err(format!("cannot run {verb}: {e}"));
        }
    };
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "child has no stdout".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "child has no stderr".to_string())?;
    let out_handle = thread::spawn(move || relay(stdout, false));
    let err_handle = thread::spawn(move || relay(stderr, true));

    let status = match child.wait() {
        Ok(status) => status,
        Err(e) => {
            spinner.stop(Some("failed"));
            return Err(format!("cannot wait for {verb}: {e}"));
        }
    };
    let _ = out_handle.join();
    let _ = err_handle.join();

    let code = exit_code(status.code());
    let final_msg = if code == 0 {
        format!("{verb} done")
    } else {
        "failed".to_string()
    };
    spinner.stop(Some(&final_msg));
    Ok(code)
}

fn relay<R: Read>(reader: R, to_stderr: bool) {
    let mut reader = BufReader::new(reader);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        if !line.ends_with('\n') {
            line.push('\n');
        }
        let _guard = TERMINAL.lock();
        // Clear any spinner frame before writing the child's line so the two
        // never share a row.
        eprint!("\r\x1b[2K");
        // Record that output is flowing so the spinner suppresses its frames.
        LAST_OUTPUT.store(
            START.get_or_init(Instant::now).elapsed().as_millis() as u64,
            Ordering::Relaxed,
        );
        if to_stderr {
            let _ = io::stderr().write_all(line.as_bytes());
            let _ = io::stderr().flush();
        } else {
            let _ = io::stdout().write_all(line.as_bytes());
            let _ = io::stdout().flush();
        }
    }
}

fn exit_code(code: Option<i32>) -> i32 {
    code.unwrap_or(1)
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

    #[test]
    fn run_streaming_returns_child_exit_code() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo out; echo err >&2; exit 7"]);
        let code = run_streaming(cmd, "Testing").unwrap();
        assert_eq!(code, 7);
    }
}
