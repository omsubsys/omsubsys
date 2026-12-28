//! Remote catalogue, watch and icon flows over a platform SSH command builder.
use crate::{
    guest_server,
    host::Host,
    host_model::{HostModel, MachineKind, ResolvedEndpoint},
    platform::{Platform, SshMode},
    transport::Task,
    window_stream::WindowStream,
};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    process::Command,
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

pub(crate) const VM_XWAYLAND_CHECK: &str = r#"extensions=$(timeout 5s systemd-run --user --pipe --wait --quiet xdpyinfo -queryExtensions) || {
    echo 'Omarchy Xwayland is not ready.' >&2
    exit 75
}
for ext in Composite DAMAGE X-Resource XTEST; do
    printf '%s\n' "$extensions" | grep -qw "$ext" || { echo "Missing Xwayland extension: $ext" >&2; exit 1; }
done
"#;

#[cfg(test)]
fn ssh(platform: &dyn Platform, p: &Host, args: &[&str]) -> Result<Command, String> {
    ssh_with_display(platform, p, args, None)
}

fn ssh_endpoint(
    platform: &dyn Platform,
    endpoint: &ResolvedEndpoint,
    args: &[&str],
) -> Result<Command, String> {
    ssh_endpoint_with_display(platform, endpoint, args, None)
}

#[cfg(test)]
fn ssh_with_display(
    platform: &dyn Platform,
    p: &Host,
    args: &[&str],
    display: Option<(u32, u32)>,
) -> Result<Command, String> {
    let endpoint = HostModel::new(platform).resolve_host(p);
    ssh_endpoint_with_display(platform, &endpoint, args, display)
}

/// Build the direct x11-bridge SSH command for a resolved endpoint.
///
/// VM endpoints use the guest-side desktop wrapper and host display sizing
/// exactly like legacy `vm://` hosts; static SSH endpoints use the plain
/// agent command.
fn ssh_endpoint_with_display(
    platform: &dyn Platform,
    endpoint: &ResolvedEndpoint,
    args: &[&str],
    display: Option<(u32, u32)>,
) -> Result<Command, String> {
    let is_vm = endpoint.machine.kind == MachineKind::Vm;
    let mut cmd = platform
        .try_ssh_endpoint_command(endpoint, SshMode::Interactive)
        .map_err(|error| error.to_string())?;
    let mut remote = if is_vm {
        String::from(
            r#"agent="$HOME/.local/bin/x11-bridge-agent"
[ -x "$agent" ] || { echo 'Use Set up access in Manage Machines to install the bridge agent.' >&2; exit 1; }
"#,
        )
    } else {
        String::from(
            r#"agent="$HOME/.local/bin/x11-bridge-agent"; [ -x "$agent" ] || agent=$(command -v x11-bridge-agent)
[ -x "$agent" ] || { echo 'Install the current x11-bridge-agent in ~/.local/bin on Linux.' >&2; exit 1; }
"#,
        )
    };
    if is_vm && args == ["list"] {
        remote.push_str(VM_XWAYLAND_CHECK);
    }
    if is_vm
        && args
            .first()
            .is_some_and(|arg| matches!(*arg, "open" | "attach-app"))
    {
        remote.push_str("exec /usr/bin/python3 -c");
        push_shell_arg(&mut remote, include_str!("../../../src/remote/vm_apps.py"));
        remote.push_str(r#" "$agent""#);
    } else {
        remote.push_str(r#"exec "$agent" --desktop"#);
    }
    let args = if let (true, Some((width, height)), ["open", rest @ ..]) = (is_vm, display, args) {
        push_shell_arg(&mut remote, "open");
        push_shell_arg(&mut remote, &format!("--host-display={width}x{height}"));
        rest
    } else {
        args
    };
    for arg in args {
        push_shell_arg(&mut remote, arg);
    }
    cmd.arg(remote);
    Ok(cmd)
}

pub fn push_shell_arg(command: &mut String, arg: &str) {
    command.push_str(" '");
    command.push_str(&arg.replace('\'', "'\\''"));
    command.push('\'');
}

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub icon: Option<Arc<[u8]>>,
}

fn read_apps(input: impl Read) -> io::Result<Vec<App>> {
    const LIMIT: u64 = 1024 * 1024;
    let mut data = String::new();
    input.take(LIMIT + 1).read_to_string(&mut data)?;
    if data.len() as u64 > LIMIT {
        return Err(io::Error::other("Application catalogue exceeds 1 MiB."));
    }
    data.lines()
        .map(|line| {
            let (id, name) = line.split_once('\t').ok_or_else(|| {
                io::Error::other("Invalid desktop catalogue. Update the Linux agent.")
            })?;
            desktop_entry(id, name)
        })
        .collect()
}

pub(crate) fn desktop_entry(id: &str, name: &str) -> io::Result<App> {
    if [id, name]
        .iter()
        .any(|s| s.is_empty() || s.len() > 4096 || s.chars().any(char::is_control))
    {
        return Err(io::Error::other("Invalid desktop entry."));
    }
    Ok(App {
        id: id.into(),
        name: name.into(),
        icon: None,
    })
}

pub fn catalogue(platform: &dyn Platform, host: &Host) -> Result<Task<Vec<App>>, String> {
    if guest_server::enabled(platform) {
        return guest_server::catalogue(platform, host);
    }
    let endpoint = HostModel::new(platform).resolve_host(host);
    catalogue_endpoint(platform, &endpoint)
}

/// Direct x11-bridge catalogue for a resolved endpoint.
///
/// Unlike [`catalogue`], this always uses the direct bridge agent and does not
/// consult the optional guest-server marker; callers that support guest-server
/// mode select it before resolving an endpoint.
pub fn catalogue_endpoint(
    platform: &dyn Platform,
    endpoint: &ResolvedEndpoint,
) -> Result<Task<Vec<App>>, String> {
    let mut command = ssh_endpoint(platform, endpoint, &["list"])?;
    if endpoint.machine.kind == MachineKind::Vm {
        // Keep the local OpenSSH diagnostics used for retry detection consistent.
        command.env("LC_ALL", "C");
    }
    Task::spawn_on(platform, command, |stdout, _stdin| read_apps(stdout))
}

pub struct Catalogue {
    platform: Arc<dyn Platform>,
    host: Host,
    started: Instant,
    next_attempt: Instant,
    task: Option<Task<Vec<App>>>,
    waiting_for_vm: bool,
    done: bool,
}

impl Catalogue {
    pub fn start(platform: Arc<dyn Platform>, host: &Host) -> Result<Self, String> {
        let started = Instant::now();
        let task = catalogue(platform.as_ref(), host)?;
        Ok(Self {
            platform,
            host: host.clone(),
            started,
            next_attempt: started,
            task: Some(task),
            waiting_for_vm: false,
            done: false,
        })
    }

    pub fn poll(&mut self) -> Option<Result<Vec<App>, String>> {
        if self.done {
            return None;
        }
        let now = Instant::now();
        let vm = matches!(self.host, Host::LocalVm { .. });
        if now - self.started >= Duration::from_secs(if vm { 60 } else { 30 }) {
            self.task = None;
            self.done = true;
            return Some(Err(if vm && self.waiting_for_vm {
                "Timed out waiting for Omarchy's SSH service and desktop. Sign in to Omarchy if needed and try again.".into()
            } else {
                "Timed out reading desktop apps.".into()
            }));
        }
        if let Some(task) = &self.task {
            let result = task.poll_result()?;
            self.task = None;
            match result {
                Err(error) if vm && error.vm_is_starting() => {
                    if !self.waiting_for_vm {
                        eprintln!(
                            "[vm-connect] Waiting for SSH and Xwayland on {}.",
                            self.host.name()
                        );
                    }
                    self.waiting_for_vm = true;
                    self.next_attempt = now + Duration::from_secs(1);
                }
                result => {
                    if self.waiting_for_vm {
                        let elapsed = self.started.elapsed().as_secs_f32();
                        let outcome = if result.is_ok() { "ready" } else { "failed" };
                        eprintln!(
                            "[vm-connect] Catalogue {outcome} on {} after {elapsed:.1}s.",
                            self.host.name()
                        );
                    }
                    self.done = true;
                    return Some(result.map_err(|error| error.message().to_owned()));
                }
            }
        } else if now >= self.next_attempt {
            match catalogue(self.platform.as_ref(), &self.host) {
                Ok(task) => self.task = Some(task),
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
            }
        }
        None
    }
}

pub fn install_linux_bundle(
    platform: &dyn Platform,
    host: &Host,
    path: &std::path::Path,
    server: Option<&str>,
) -> Result<Task<()>, String> {
    let mut archive = File::open(path).map_err(|error| error.to_string())?;
    let endpoint = HostModel::new(platform).resolve_host(host);
    let mut command = platform
        .try_ssh_endpoint_command(&endpoint, SshMode::Interactive)
        .map_err(|error| error.to_string())?;
    let mut script = String::from("set --");
    push_shell_arg(&mut script, server.unwrap_or_default());
    script.push_str(include_str!("../../../src/remote/install-linux.sh"));
    command.arg(script);
    Task::spawn_on(platform, command, move |mut stdout, mut stdin| {
        let sent = io::copy(&mut archive, &mut stdin);
        drop(stdin);
        io::copy(&mut stdout, &mut io::sink())?;
        match sent {
            Err(error) if error.kind() != io::ErrorKind::BrokenPipe => Err(error),
            _ => Ok(()),
        }
    })
}

pub type Icons = HashMap<String, Arc<[u8]>>;

pub fn icons(platform: &dyn Platform, host: &Host, apps: &[App]) -> Result<Task<Icons>, String> {
    let ids = apps
        .iter()
        .map(|app| app.id.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let endpoint = HostModel::new(platform).resolve_host(host);
    let mut command = platform
        .try_ssh_endpoint_command(&endpoint, SshMode::Interactive)
        .map_err(|error| error.to_string())?;
    let mut script = String::from("command -v python3 >/dev/null || exit 0; exec python3 -c");
    push_shell_arg(&mut script, include_str!("../../../src/remote/icons.py"));
    command.arg(script);
    Task::spawn_on(platform, command, move |stdout, mut stdin| {
        // The helper can exit without reading when Python is unavailable.
        if let Err(error) = stdin.write_all(ids.as_bytes())
            && error.kind() != io::ErrorKind::BrokenPipe
        {
            return Err(error);
        }
        drop(stdin);
        read_icons(BufReader::new(stdout))
    })
}

fn read_icons(mut reader: impl BufRead) -> io::Result<Icons> {
    let invalid = || io::Error::other("Invalid remote icon catalogue");
    let mut remaining = 16 * 1024 * 1024;
    let mut icons = Icons::new();
    loop {
        let mut header = String::new();
        let size = reader.by_ref().take(4112).read_line(&mut header)?;
        if size == 0 {
            return Ok(icons);
        }
        let (id, length) = header
            .strip_suffix('\n')
            .and_then(|line| line.split_once('\t'))
            .ok_or_else(invalid)?;
        let length = length
            .parse::<usize>()
            .ok()
            .filter(|length| (24..=96 * 1024).contains(length))
            .ok_or_else(invalid)?;
        if id.is_empty()
            || id.len() > 4096
            || id.chars().any(char::is_control)
            || size + length > remaining
        {
            return Err(invalid());
        }
        remaining -= size + length;
        let mut data = vec![0; length];
        reader.read_exact(&mut data).map_err(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                invalid()
            } else {
                error
            }
        })?;
        if data.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR")
            && [16, 20].into_iter().all(|i| {
                (1..=128).contains(&u32::from_be_bytes(data[i..i + 4].try_into().unwrap()))
            })
        {
            icons.insert(id.into(), data.into());
        }
    }
}

pub struct Watch {
    pub task: Task<()>,
    pub windows: Receiver<u32>,
}
pub fn watch(
    platform: &dyn Platform,
    p: &Host,
    token: &str,
    app: &App,
    display: Option<(u32, u32)>,
) -> Result<Watch, String> {
    let endpoint = HostModel::new(platform).resolve_host(p);
    watch_endpoint(platform, &endpoint, token, app, display)
}

/// Open (or reconnect to) an application through the direct x11-bridge agent
/// and watch for its X11 window ids.
pub fn watch_endpoint(
    platform: &dyn Platform,
    endpoint: &ResolvedEndpoint,
    token: &str,
    app: &App,
    display: Option<(u32, u32)>,
) -> Result<Watch, String> {
    let command =
        ssh_endpoint_with_display(platform, endpoint, &["open", token, &app.id], display)?;
    let (tx, windows) = mpsc::sync_channel(64);
    let task = Task::spawn_on(platform, command, move |stdout, _keep_stdin_open| {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = String::new();
            if reader.by_ref().take(16).read_line(&mut line)? == 0 {
                return Ok(());
            }
            let id = line
                .strip_suffix('\n')
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|id| *id != 0)
                .ok_or_else(|| io::Error::other("Invalid X11 window ID from agent."))?;
            if tx.send(id).is_err() {
                return Ok(());
            }
        }
    })?;
    Ok(Watch { task, windows })
}

pub fn stream(
    platform: &dyn Platform,
    p: &Host,
    token: &str,
    xid: u32,
    app: &App,
) -> Result<WindowStream, String> {
    let endpoint = HostModel::new(platform).resolve_host(p);
    stream_endpoint(platform, &endpoint, token, xid, app)
}

/// Attach one window stream connection to a discovered X11 window.
pub fn stream_endpoint(
    platform: &dyn Platform,
    endpoint: &ResolvedEndpoint,
    token: &str,
    xid: u32,
    app: &App,
) -> Result<WindowStream, String> {
    WindowStream::start_on(
        platform,
        ssh_endpoint(
            platform,
            endpoint,
            &["attach-app", token, &xid.to_string(), &app.id],
        )?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestPlatform;

    fn remote_shell(command: &Command) -> &str {
        command.get_args().last().unwrap().to_str().unwrap()
    }

    #[test]
    fn catalogue_timeout_is_reported_once() {
        let platform = Arc::new(TestPlatform::new());
        let started = Instant::now() - Duration::from_secs(60);
        let mut catalogue = Catalogue {
            platform,
            host: Host::parse("vm://guest:2222").unwrap(),
            started,
            next_attempt: started,
            task: None,
            waiting_for_vm: true,
            done: false,
        };
        assert!(
            catalogue
                .poll()
                .unwrap()
                .unwrap_err()
                .contains("Timed out waiting")
        );
        assert!(catalogue.poll().is_none());
    }

    #[test]
    fn catalogue_preserves_names_and_rejects_broken_records() {
        assert_eq!(
            read_apps("org.edit.desktop\tÉditor\n".as_bytes()).unwrap()[0].name,
            "Éditor"
        );
        for data in ["missing-fields", "bad\tname\tmore", "\tname", "id\t"] {
            assert!(read_apps(data.as_bytes()).is_err());
        }
        assert!(read_apps(vec![b'x'; 1024 * 1024 + 1].as_slice()).is_err());
    }
    #[test]
    fn vm_open_passes_host_size_only_to_the_vm_wrapper() {
        let platform = TestPlatform::new();
        let vm = Host::parse("vm://guest:2222").unwrap();
        let args = ["open", "token", "app.desktop"];
        let command = ssh_with_display(&platform, &vm, &args, Some((1440, 900))).unwrap();
        assert!(
            remote_shell(&command)
                .ends_with(" 'open' '--host-display=1440x900' 'token' 'app.desktop'")
        );
        let no_size = ssh_with_display(&platform, &vm, &args, None).unwrap();
        assert!(remote_shell(&no_size).ends_with(" 'open' 'token' 'app.desktop'"));
        let attach = ssh_with_display(
            &platform,
            &vm,
            &["attach-app", "token", "1", "app.desktop"],
            Some((1440, 900)),
        )
        .unwrap();
        assert!(remote_shell(&attach).ends_with(" 'attach-app' 'token' '1' 'app.desktop'"));
        let ssh_host = Host::parse("studio").unwrap();
        let regular = ssh_with_display(&platform, &ssh_host, &args, Some((1440, 900))).unwrap();
        assert!(remote_shell(&regular).ends_with(" 'open' 'token' 'app.desktop'"));
        assert!(!remote_shell(&regular).contains("--host-display="));
        let list = ssh_with_display(&platform, &vm, &["list"], Some((1440, 900))).unwrap();
        let list_shell = remote_shell(&list);
        assert!(list_shell.contains(VM_XWAYLAND_CHECK));
        assert!(list_shell.ends_with(" 'list'"));
    }

    #[test]
    fn desktop_ids_remain_one_remote_argument() {
        let platform = TestPlatform::new();
        let p = Host::parse("test").unwrap();
        let id = "a' b$(false).desktop";
        let cmd = ssh(&platform, &p, &["launch", "token", id]).unwrap();
        let shell = cmd
            .get_args()
            .last()
            .unwrap()
            .to_str()
            .unwrap()
            .split_once(" --desktop ")
            .unwrap()
            .1;
        assert!(shell.ends_with("'launch' 'token' 'a'\\'' b$(false).desktop'"));
        #[cfg(unix)]
        {
            let output = Command::new("sh")
                .args(["-c", &format!("set -- {shell}; printf '%s' \"$3\"")])
                .output()
                .unwrap();
            assert_eq!(output.stdout, id.as_bytes());
        }
    }
}
