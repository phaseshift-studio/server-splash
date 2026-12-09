//! Declared services: a shell command that becomes a dashboard tile.
//!
//! Discovery finds what is listening; this module adds what is not. Each entry in
//! `services.toml` is one card, and clicking it runs the declared command **on this
//! host** and shows its output. The command is fixed by the file — nothing from the
//! browser reaches it — so the declaration is the trust boundary.
//!
//! Keep the file root-owned and read-only, and only declare commands you would be
//! happy for anyone who can reach the dashboard to run.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;

/// How long a command may run before it is killed, unless the entry says otherwise.
const DEFAULT_TIMEOUT_SECS: u64 = 10;
/// Hard ceiling on a per-entry timeout, so a typo cannot pin a request thread forever.
const MAX_TIMEOUT_SECS: u64 = 300;
/// How much stdout/stderr is kept, unless the entry says otherwise.
pub(crate) const DEFAULT_MAX_BYTES: usize = 256 * 1024;
/// Hard ceiling on kept output, so one command cannot exhaust the server's memory.
const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_ICON: &str = "📜";
const DEFAULT_GROUP: &str = "Scripts";

/// One declared service, already validated and defaulted.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ScriptService {
    /// URL-safe identity used in `/_splash/run/<id>`. Stable across edits of `name`.
    pub id: String,
    pub name: String,
    pub desc: String,
    pub icon: String,
    pub group: String,
    /// Run with `/bin/sh -c`, so pipes, `&&` and quoted arguments all work.
    pub command: String,
    pub timeout_secs: u64,
    pub max_bytes: usize,
    /// Working directory for the child. `~` is expanded.
    pub cwd: Option<PathBuf>,
    pub enabled: bool,
}

/// The result of one execution, in the shape the HTTP endpoint serialises.
#[derive(Debug, Clone, Default)]
pub(crate) struct ScriptRun {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// At least one stream hit `max_bytes`; the output shown is the beginning.
    pub truncated: bool,
    pub duration_ms: u64,
    /// Present only when the process could not be started at all.
    pub error: Option<String>,
}

impl ScriptService {
    /// The dashboard-card form of this entry.
    ///
    /// `script` is what the generator keys on to render a run button instead of a
    /// link; `protocol = "script"` also keeps it out of every URL-building path.
    pub(crate) fn to_splash_service(&self) -> crate::wizard::SplashService {
        let mut svc = crate::wizard::SplashService::blank();
        svc.id = Some(format!("script:{}", self.id));
        svc.source = Some("script".to_string());
        svc.protocol = "script".to_string();
        svc.name = self.name.clone();
        svc.desc = self.desc.clone();
        svc.icon = self.icon.clone();
        svc.group = if self.group.trim().is_empty() {
            DEFAULT_GROUP.to_string()
        } else {
            self.group.clone()
        };
        svc.script = Some(self.id.clone());
        svc.alive = true;
        svc.icon_specific = true;
        svc.name_specific = true;
        svc.desc_specific = !self.desc.is_empty();
        svc
    }
}

/// The `[[service]]` array of `services.toml`.
#[derive(Debug, Default, Deserialize)]
struct ServiceFile {
    #[serde(default)]
    service: Vec<RawService>,
}

#[derive(Debug, Deserialize)]
struct RawService {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    desc: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    max_bytes: Option<usize>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
}

/// Read and validate `path`, printing a warning for each entry that is skipped.
///
/// A missing file is not an error: it is the normal state of a dashboard with no
/// declared services. Every other read/parse failure is reported and yields an empty
/// list, so a broken declaration file never takes the dashboard down with it.
pub(crate) fn load(path: &Path) -> Vec<ScriptService> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            eprintln!(
                "  \x1b[33mwarning\x1b[0m: cannot read {}: {e}",
                path.display()
            );
            return Vec::new();
        }
    };

    let parsed: ServiceFile = match toml::from_str(&text) {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!(
                "  \x1b[31mwarning\x1b[0m: {} is not valid TOML ({e}); ignoring it",
                path.display()
            );
            return Vec::new();
        }
    };

    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (index, raw) in parsed.service.into_iter().enumerate() {
        let position = index + 1;
        let Some(name) = clean(raw.name) else {
            eprintln!(
                "  \x1b[33mwarning\x1b[0m: {} service #{position} has no name; skipping it",
                path.display()
            );
            continue;
        };
        let Some(command) = clean(raw.command) else {
            eprintln!(
                "  \x1b[33mwarning\x1b[0m: {} service {name:?} has no command; skipping it",
                path.display()
            );
            continue;
        };

        let id = match clean(raw.id) {
            Some(id) if valid_id(&id) => id,
            Some(id) => {
                eprintln!(
                    "  \x1b[33mwarning\x1b[0m: {} service {name:?} has id {id:?}; use letters, digits, '.', '_' or '-'; skipping it",
                    path.display()
                );
                continue;
            }
            None => slugify(&name),
        };
        if !seen.insert(id.clone()) {
            eprintln!(
                "  \x1b[33mwarning\x1b[0m: {} has two services with id {id:?}; keeping the first",
                path.display()
            );
            continue;
        }

        let cwd = clean(raw.cwd).map(|cwd| expand_home(&cwd));
        if let Some(dir) = &cwd {
            if !dir.is_dir() {
                eprintln!(
                    "  \x1b[33mwarning\x1b[0m: service {name:?} uses cwd {} which is not a directory",
                    dir.display()
                );
            }
        }

        out.push(ScriptService {
            id,
            name,
            desc: clean(raw.desc).unwrap_or_default(),
            icon: clean(raw.icon).unwrap_or_else(|| DEFAULT_ICON.to_string()),
            group: clean(raw.group).unwrap_or_else(|| DEFAULT_GROUP.to_string()),
            command,
            timeout_secs: raw
                .timeout_secs
                .unwrap_or(DEFAULT_TIMEOUT_SECS)
                .clamp(1, MAX_TIMEOUT_SECS),
            max_bytes: raw
                .max_bytes
                .unwrap_or(DEFAULT_MAX_BYTES)
                .clamp(1024, MAX_OUTPUT_BYTES),
            cwd,
            enabled: raw.enabled.unwrap_or(true),
        });
    }
    out
}

/// Load, then drop entries the operator disabled.
pub(crate) fn load_enabled(path: &Path) -> Vec<ScriptService> {
    load(path).into_iter().filter(|s| s.enabled).collect()
}

/// The page/endpoint view of the scripts: the file first, then built-ins whose ids
/// the file does not already define. A `services.toml` entry therefore wins when it
/// deliberately reuses a built-in id.
pub(crate) fn load_effective(path: &Path, builtins: Vec<ScriptService>) -> Vec<ScriptService> {
    let mut all = load_enabled(path);
    let mut seen: HashSet<String> = all.iter().map(|s| s.id.clone()).collect();
    for service in builtins {
        if seen.insert(service.id.clone()) {
            all.push(service);
        }
    }
    all
}

/// Run `script` and capture a bounded amount of stdout/stderr.
///
/// The child gets its own process group, so a timeout can kill the whole tree instead
/// of leaving `sleep 100` behind. Reads happen on dedicated threads: a command that
/// writes more than a pipe buffer must be drained while it runs, not after it exits, or
/// it deadlocks against us.
pub(crate) fn run(script: &ScriptService) -> ScriptRun {
    let started = Instant::now();
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(&script.command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = &script.cwd {
        command.current_dir(cwd);
    }
    // The dashboard renders ANSI. Many tools turn colour off when stdout is a pipe,
    // so ask them to keep it. The server's own NO_COLOR/TERM describe its console,
    // not the browser panel, so they do not apply to the command's output.
    command
        .env("CLICOLOR_FORCE", "1")
        .env("FORCE_COLOR", "1")
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            return ScriptRun {
                error: Some(format!("cannot start /bin/sh: {e}")),
                duration_ms: started.elapsed().as_millis() as u64,
                ..ScriptRun::default()
            }
        }
    };

    let stdout = spawn_reader(child.stdout.take().expect("stdout was piped"), script.max_bytes);
    let stderr = spawn_reader(child.stderr.take().expect("stderr was piped"), script.max_bytes);

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(e) => {
                kill_group(&mut child);
                let _ = child.wait();
                let _ = stdout.join();
                let _ = stderr.join();
                return ScriptRun {
                    error: Some(format!("cannot wait for the process: {e}")),
                    duration_ms: started.elapsed().as_millis() as u64,
                    ..ScriptRun::default()
                };
            }
        }
        if started.elapsed() >= Duration::from_secs(script.timeout_secs) {
            kill_group(&mut child);
            let _ = child.wait();
            let (stdout, stdout_truncated) = join_reader(stdout);
            let (stderr, stderr_truncated) = join_reader(stderr);
            return ScriptRun {
                stdout,
                stderr,
                exit_code: None,
                timed_out: true,
                truncated: stdout_truncated || stderr_truncated,
                duration_ms: started.elapsed().as_millis() as u64,
                error: None,
            };
        }
        thread::sleep(Duration::from_millis(20));
    };

    let (stdout_text, stdout_truncated) = join_reader(stdout);
    let (stderr_text, stderr_truncated) = join_reader(stderr);
    ScriptRun {
        stdout: stdout_text,
        stderr: stderr_text,
        exit_code: status.and_then(|s| s.code()),
        timed_out: false,
        truncated: stdout_truncated || stderr_truncated,
        duration_ms: started.elapsed().as_millis() as u64,
        error: None,
    }
}

fn spawn_reader<R: Read + Send + 'static>(
    mut pipe: R,
    limit: usize,
) -> thread::JoinHandle<(String, bool)> {
    thread::spawn(move || {
        let mut kept: Vec<u8> = Vec::with_capacity(limit.min(64 * 1024));
        let mut chunk = [0u8; 8192];
        let mut truncated = false;
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let room = limit.saturating_sub(kept.len());
                    if room > 0 {
                        kept.extend_from_slice(&chunk[..n.min(room)]);
                    }
                    if n > room {
                        truncated = true;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        (String::from_utf8_lossy(&kept).into_owned(), truncated)
    })
}

fn join_reader(handle: thread::JoinHandle<(String, bool)>) -> (String, bool) {
    handle.join().unwrap_or_else(|_| {
        eprintln!("  \x1b[33mwarning\x1b[0m: a script reader thread panicked");
        (String::new(), false)
    })
}

/// Kill the child and anything it spawned.
///
/// The child is a process-group leader (see `run`), so a negative pid reaches the
/// whole tree. `kill` is a shell builtin, which keeps this dependency-free on the
/// minimal runtime image.
#[cfg(unix)]
fn kill_group(child: &mut Child) {
    let pgid = child.id();
    let _ = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("kill -9 -{pgid} 2>/dev/null"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
}

#[cfg(not(unix))]
fn kill_group(child: &mut Child) {
    let _ = child.kill();
}

/// A documented starter file that parses to zero services.
pub(crate) fn scaffold() -> String {
    "\
# server-splash declared services
#
# Each [[service]] block becomes a dashboard tile. Clicking the tile runs `command`
# with `/bin/sh -c` on the dashboard host and shows its output. Live output requires
# the page to be served by `splash --serve`; a static deploy shows a notice instead.
#
# The file is root-owned and read-only on purpose: anyone who can reach the dashboard
# can run every command declared here. Prefer read-only diagnostic commands.
#
# Drop the leading '#' from the example below, then edit it.
#
# [[service]]
# id = \"disk-health\"          # optional; defaults to a slug of name
# name = \"Disk health\"
# desc = \"SMART summary for the boot disk\"
# icon = \"💾\"
# group = \"Scripts\"
# command = \"/opt/splash-scripts/disk-health.sh\"
# timeout_secs = 10
# max_bytes = 262144
# cwd = \"/\"
# enabled = true
"
    .to_string()
}

fn clean(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut dashed = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dashed = false;
        } else if !dashed && !out.is_empty() {
            out.push('-');
            dashed = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "script".to_string()
    } else {
        out
    }
}

fn expand_home(path: &str) -> PathBuf {
    if path == "~" {
        if let Some(home) = dirs::home_dir() {
            return home;
        }
    }
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str, body: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "splash-scripts-{}-{name}.toml",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, body).unwrap();
        path
    }

    fn service(name: &str, command: &str, timeout_secs: u64, max_bytes: usize) -> ScriptService {
        ScriptService {
            id: slugify(name),
            name: name.to_string(),
            desc: String::new(),
            icon: DEFAULT_ICON.to_string(),
            group: DEFAULT_GROUP.to_string(),
            command: command.to_string(),
            timeout_secs,
            max_bytes,
            cwd: None,
            enabled: true,
        }
    }

    #[test]
    fn parses_a_declared_service() {
        let path = temp_file(
            "parse",
            r#"
[[service]]
id = "disk-health"
name = "Disk health"
desc = "SMART summary"
icon = "💾"
group = "Health"
command = "/usr/local/bin/disk.sh"
timeout_secs = 5
max_bytes = 4096
cwd = "/tmp"
enabled = false
"#,
        );
        let services = load(&path);
        std::fs::remove_file(&path).ok();

        assert_eq!(services.len(), 1);
        let svc = &services[0];
        assert_eq!(svc.id, "disk-health");
        assert_eq!(svc.name, "Disk health");
        assert_eq!(svc.desc, "SMART summary");
        assert_eq!(svc.icon, "💾");
        assert_eq!(svc.group, "Health");
        assert_eq!(svc.command, "/usr/local/bin/disk.sh");
        assert_eq!(svc.timeout_secs, 5);
        assert_eq!(svc.max_bytes, 4096);
        assert_eq!(svc.cwd.as_deref(), Some(Path::new("/tmp")));
        assert!(!svc.enabled);
    }

    #[test]
    fn fills_in_defaults_and_slugs_the_id() {
        let path = temp_file(
            "defaults",
            "[[service]]\nname = \"Disk health!\"\ncommand = \"true\"\n",
        );
        let services = load(&path);
        std::fs::remove_file(&path).ok();

        assert_eq!(services.len(), 1);
        let svc = &services[0];
        assert_eq!(svc.id, "disk-health");
        assert_eq!(svc.icon, DEFAULT_ICON);
        assert_eq!(svc.group, DEFAULT_GROUP);
        assert_eq!(svc.timeout_secs, DEFAULT_TIMEOUT_SECS);
        assert_eq!(svc.max_bytes, DEFAULT_MAX_BYTES);
        assert!(svc.enabled);
    }

    #[test]
    fn a_missing_file_is_an_empty_list() {
        let path = std::env::temp_dir().join("splash-scripts-does-not-exist.toml");
        std::fs::remove_file(&path).ok();
        assert!(load(&path).is_empty());
    }

    #[test]
    fn a_malformed_file_is_reported_not_fatal() {
        let path = temp_file("malformed", "[[service]\nname =");
        assert!(load(&path).is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn entries_without_a_name_or_command_are_skipped() {
        let path = temp_file(
            "required",
            "[[service]]\ncommand = \"true\"\n\n[[service]]\nname = \"No command\"\n",
        );
        assert!(load(&path).is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn an_invalid_explicit_id_is_skipped() {
        let path = temp_file(
            "bad-id",
            "[[service]]\nid = \"a/b\"\nname = \"Nope\"\ncommand = \"true\"\n",
        );
        assert!(load(&path).is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn duplicate_ids_keep_the_first() {
        let path = temp_file(
            "dupe",
            "[[service]]\nname = \"Same\"\ncommand = \"echo first\"\n\
             [[service]]\nname = \"Same\"\ncommand = \"echo second\"\n",
        );
        let services = load(&path);
        assert_eq!(services.len(), 1);
        assert_eq!(services[0].command, "echo first");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn disabled_entries_are_left_out_of_the_page_list() {
        let path = temp_file(
            "disabled",
            "[[service]]\nname = \"Hidden\"\ncommand = \"true\"\nenabled = false\n",
        );
        assert_eq!(load(&path).len(), 1);
        assert!(load_enabled(&path).is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_declared_entry_overrides_a_builtin_with_the_same_id() {
        let path = temp_file(
            "override",
            "[[service]]\nid = \"memory\"\nname = \"Mine\"\ncommand = \"true\"\n",
        );
        let builtin = crate::builtin_scripts::find("memory").unwrap().to_service();
        let effective = load_effective(&path, vec![builtin]);
        std::fs::remove_file(&path).ok();

        assert_eq!(effective.len(), 1, "the duplicate id must not appear twice");
        assert_eq!(effective[0].name, "Mine", "the file wins");
    }

    #[test]
    fn builtins_fill_in_when_the_file_has_nothing() {
        let path = std::env::temp_dir().join("splash-scripts-no-file-builtins.toml");
        std::fs::remove_file(&path).ok();
        let builtins = crate::builtin_scripts::resolve(&["memory".to_string(), "kernel".to_string()]);
        let effective = load_effective(&path, builtins);
        assert_eq!(effective.len(), 2);
        assert_eq!(effective[0].id, "memory");
    }

    #[test]
    fn the_card_form_is_a_run_button() {
        let svc = service("Disk health", "true", 10, 1024).to_splash_service();
        assert_eq!(svc.name, "Disk health");
        assert_eq!(svc.protocol, "script");
        assert_eq!(svc.script.as_deref(), Some("disk-health"));
        assert!(svc.port.is_none(), "a declared service is not a port");
    }

    #[test]
    fn captures_stdout_and_the_exit_code() {
        let run = run(&service("ok", "printf 'hello\\n'", 5, 1024));
        assert!(!run.timed_out);
        assert_eq!(run.error, None);
        assert_eq!(run.stdout, "hello\n");
        assert_eq!(run.exit_code, Some(0));
    }

    #[test]
    fn captures_stderr_and_a_nonzero_exit() {
        let run = run(&service("fail", "printf oops >&2; exit 3", 5, 1024));
        assert_eq!(run.stderr, "oops");
        assert_eq!(run.exit_code, Some(3));
        assert!(!run.timed_out);
    }

    #[test]
    fn asks_commands_to_colour_their_piped_output() {
        let run = run(&service("colour-env", "printf %s \"$CLICOLOR_FORCE\"", 5, 1024));
        assert_eq!(run.stdout, "1", "piped output must still be coloured");
    }

    #[test]
    fn kills_a_command_that_runs_too_long() {
        let started = Instant::now();
        let run = run(&service("slow", "sleep 5", 1, 1024));
        assert!(run.timed_out, "the timeout must be reported");
        assert!(started.elapsed() < Duration::from_secs(4), "it must be killed early");
        assert_eq!(run.exit_code, None);
    }

    #[test]
    fn keeps_only_the_declared_number_of_bytes() {
        let run = run(&service(
            "loud",
            "head -c 4096 /dev/zero | tr '\\0' x",
            5,
            1024,
        ));
        assert!(run.truncated, "more output than the cap must be flagged");
        assert_eq!(run.stdout.len(), 1024, "only the cap is kept");
        assert!(run.stdout.chars().all(|c| c == 'x'));
    }

    #[test]
    fn a_cwd_is_honoured() {
        let mut svc = service("pwd", "pwd", 5, 1024);
        svc.cwd = Some(std::env::temp_dir());
        let run = run(&svc);
        assert_eq!(
            run.stdout.trim(),
            std::env::temp_dir().to_string_lossy(),
            "the child runs in the declared directory"
        );
    }

    #[test]
    fn the_shipped_example_parses() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/services.toml");
        let services = load(&path);
        let ids: Vec<&str> = services.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["disk-usage", "memory", "kernel"], "the README example stays runnable");
    }

    #[test]
    fn scaffold_is_a_documented_file_with_no_entries() {
        let path = temp_file("scaffold", &scaffold());
        assert!(load(&path).is_empty(), "all examples stay commented out");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn ids_are_url_safe() {
        assert_eq!(slugify("Disk health"), "disk-health");
        assert_eq!(slugify("A  B"), "a-b");
        assert_eq!(slugify("!!!"), "script");
        assert!(valid_id("disk-health_2.0"));
        assert!(!valid_id("a/b"));
        assert!(!valid_id(""));
    }
}
