//! Versioned guest control over SSH. Window streams still use the bridge protocol.
use crate::{
    host::Host,
    host_model::HostModel,
    platform::{Platform, SshMode},
    remote::{App, VM_XWAYLAND_CHECK, desktop_entry, push_shell_arg},
    transport::Task,
    window_stream::WindowStream,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{self, BufRead, BufReader, Read, Write},
    thread,
    time::Duration,
};

const REVISION: &str = include_str!("../../../.github/guest-server-rev");
const VERSION: u32 = 1;
const MAX_REQUEST: usize = 8192;
const MAX_RESPONSE: u64 = 4 * 1024 * 1024;

pub fn revision() -> &'static str {
    REVISION.trim()
}

pub fn marker(platform: &dyn Platform) -> std::path::PathBuf {
    platform.config_path().with_extension("guest-server")
}

pub fn enabled(platform: &dyn Platform) -> bool {
    marker(platform).is_file()
}

#[derive(Deserialize)]
struct Hello {
    version: u32,
    generation: String,
    capabilities: Vec<String>,
}

impl Hello {
    fn require(&self, required: &[&str]) -> io::Result<()> {
        if self.version != VERSION || self.generation.is_empty() {
            return Err(io::Error::other("Incompatible guest server handshake."));
        }
        for capability in required {
            if !self
                .capabilities
                .iter()
                .any(|available| available == capability)
            {
                return Err(io::Error::other(format!(
                    "Guest server is missing capability: {capability}."
                )));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reply {
    Ok(Value),
    Error { code: String, message: String },
}

struct Control {
    reader: BufReader<Box<dyn Read + Send>>,
    writer: Box<dyn Write + Send>,
}

impl Control {
    fn request<T: serde::de::DeserializeOwned>(&mut self, request: Value) -> io::Result<T> {
        let mut line = serde_json::to_vec(&request)?;
        line.push(b'\n');
        if line.len() > MAX_REQUEST {
            return Err(io::Error::other("Guest server request exceeds 8192 bytes."));
        }
        self.writer.write_all(&line)?;
        read_reply(&mut self.reader)
    }

    fn hello(&mut self, required: &[&str]) -> io::Result<Hello> {
        let hello: Hello = self.request(json!({"op": "hello", "version": VERSION}))?;
        hello.require(required)?;
        Ok(hello)
    }
}

fn read_reply<T: serde::de::DeserializeOwned>(reader: &mut impl BufRead) -> io::Result<T> {
    let mut line = Vec::new();
    reader.take(MAX_RESPONSE + 1).read_until(b'\n', &mut line)?;
    if line.is_empty() {
        return Err(io::Error::other(
            "Guest server closed the control connection.",
        ));
    }
    if line.len() as u64 > MAX_RESPONSE || !line.ends_with(b"\n") {
        return Err(io::Error::other("Invalid guest server response framing."));
    }
    match serde_json::from_slice(&line)? {
        Reply::Ok(payload) => Ok(serde_json::from_value(payload)?),
        Reply::Error { code, message } => {
            Err(io::Error::other(format!("Guest server: {code}: {message}")))
        }
    }
}

fn exchange<T: Send + 'static>(
    platform: &dyn Platform,
    host: &Host,
    check_desktop: bool,
    work: impl FnOnce(&mut Control) -> io::Result<T> + Send + 'static,
) -> Result<Task<T>, String> {
    let endpoint = HostModel::new(platform).resolve_host(host);
    let mut command = platform
        .try_ssh_endpoint_command(&endpoint, SshMode::Interactive)
        .map_err(|error| error.to_string())?;
    let desktop_check = if check_desktop && matches!(host, Host::LocalVm { .. }) {
        command.env("LC_ALL", "C");
        VM_XWAYLAND_CHECK
    } else {
        ""
    };
    command.arg(format!(
        r#"set -eu
server="$HOME/.local/bin/launchpad-server-{}"
if [ ! -x "$server" ]; then
    echo 'Install the guest server using Set up access in omsubsys, or disable guest server mode.' >&2
    exit 1
fi
{desktop_check}exec "$server" connect"#,
        revision()
    ));
    Task::spawn_on(platform, command, move |stdout, stdin| {
        work(&mut Control {
            reader: BufReader::new(stdout),
            writer: stdin,
        })
    })
}

#[derive(Deserialize)]
struct ListedApp {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct Catalogue {
    apps: Vec<ListedApp>,
}

pub fn catalogue(platform: &dyn Platform, host: &Host) -> Result<Task<Vec<App>>, String> {
    exchange(platform, host, true, |control| {
        control.hello(&["list_apps"])?;
        let catalogue: Catalogue = control.request(json!({"op": "list_apps"}))?;
        catalogue
            .apps
            .into_iter()
            .map(|app| desktop_entry(&app.id, &app.name))
            .collect()
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    generation: String,
    handle: String,
}

#[derive(Deserialize)]
struct WindowHandle {
    handle: String,
}

#[derive(Deserialize)]
struct Snapshot {
    windows: Vec<WindowHandle>,
}

impl Snapshot {
    fn contains(&self, handle: &str) -> bool {
        self.windows.iter().any(|window| window.handle == handle)
    }

    fn validate(&self) -> io::Result<()> {
        let mut handles = HashSet::new();
        if self
            .windows
            .iter()
            .all(|window| !window.handle.is_empty() && handles.insert(window.handle.as_str()))
        {
            Ok(())
        } else {
            Err(io::Error::other(
                "Guest server returned invalid or duplicate windows.",
            ))
        }
    }
}

#[derive(Deserialize)]
struct Resolved {
    transport: String,
    argv: Vec<String>,
}

pub struct Attachment {
    pub target: Target,
    stream: Resolved,
}

pub fn attach(
    platform: &dyn Platform,
    host: &Host,
    app: &App,
    previous: Option<Target>,
) -> Result<Task<Attachment>, String> {
    let id = app.id.clone();
    exchange(platform, host, false, move |control| {
        let hello = control.hello(&["snapshot", "launch", "resolve_attach", "input"])?;
        let snapshot: Snapshot = control.request(json!({"op": "snapshot"}))?;
        snapshot.validate()?;
        let handle = match previous {
            Some(target) if target.generation == hello.generation => {
                if !snapshot.contains(&target.handle) {
                    return Err(io::Error::other(
                        "Guest server: stale_handle: window is no longer available.",
                    ));
                }
                target.handle
            }
            // v1 handles expire on restart. The launch operation reuses the app
            // window when the bridge can identify it.
            _ => {
                control
                    .request::<WindowHandle>(json!({"op": "launch", "app": id}))?
                    .handle
            }
        };
        let stream: Resolved = control.request(json!({
            "op": "resolve_attach", "handle": handle, "input": true
        }))?;
        stream.command(&handle)?;
        Ok(Attachment {
            target: Target {
                generation: hello.generation,
                handle,
            },
            stream,
        })
    })
}

impl Resolved {
    fn command(&self, handle: &str) -> io::Result<String> {
        let [program, verb, id, input] = self.argv.as_slice() else {
            return Err(io::Error::other("Unexpected guest server stream command."));
        };
        if self.transport != "x11-bridge-stdio"
            || !program.starts_with('/')
            || program.contains('\0')
            || verb != "stream"
            || id != handle
            || handle.is_empty()
            || handle.chars().any(char::is_control)
            || input != "--input"
        {
            return Err(io::Error::other("Unexpected guest server stream command."));
        }
        let mut command = "exec".to_owned();
        for arg in &self.argv {
            push_shell_arg(&mut command, arg);
        }
        Ok(command)
    }
}

impl Attachment {
    pub fn stream(self, platform: &dyn Platform, host: &Host) -> Result<WindowStream, String> {
        let endpoint = HostModel::new(platform).resolve_host(host);
        let mut command = platform
            .try_ssh_endpoint_command(&endpoint, SshMode::Interactive)
            .map_err(|error| error.to_string())?;
        command.arg(
            self.stream
                .command(&self.target.handle)
                .map_err(|e| e.to_string())?,
        );
        WindowStream::start_on(platform, command)
    }
}

pub fn hold(platform: &dyn Platform, host: &Host, target: Target) -> Result<Task<()>, String> {
    exchange(platform, host, false, move |control| {
        let hello = control.hello(&["snapshot"])?;
        if hello.generation != target.generation {
            return Err(io::Error::other("Guest server restarted."));
        }
        loop {
            let snapshot: Snapshot = control.request(json!({"op": "snapshot"}))?;
            snapshot.validate()?;
            // A minimized window can disappear from the snapshot. Let the
            // bridge decide whether the viewer has actually been destroyed.
            thread::sleep(Duration::from_secs(3));
        }
    })
}

pub fn close(platform: &dyn Platform, host: &Host, target: Target) -> Result<Task<()>, String> {
    exchange(platform, host, false, move |control| {
        let hello = control.hello(&["close"])?;
        if hello.generation != target.generation {
            return Err(io::Error::other(
                "Guest server restarted. Reopen the viewer before closing its remote window.",
            ));
        }
        let result: Value = control.request(json!({"op": "close", "handle": target.handle}))?;
        if result.get("accepted").and_then(Value::as_bool) != Some(true) {
            return Err(io::Error::other(
                "Guest app did not accept a close request.",
            ));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_replies_require_newline_and_report_protocol_faults() {
        assert_eq!(
            read_reply::<Value>(&mut &b"{\"ok\":{\"accepted\":true}}\n"[..]).unwrap(),
            json!({"accepted": true})
        );
        for reply in ["", "{\"ok\":{}}", "{\"error\":{}}\n"] {
            assert!(read_reply::<Value>(&mut reply.as_bytes()).is_err());
        }
        let reply = r#"{"error":{"code":"incompatible_version","message":"Requires v1"}}"#;
        assert!(
            read_reply::<Value>(&mut format!("{reply}\n").as_bytes())
                .unwrap_err()
                .to_string()
                .contains("incompatible_version")
        );
    }

    #[test]
    fn stream_commands_quote_the_server_path_and_check_the_handle() {
        let stream = Resolved {
            transport: "x11-bridge-stdio".into(),
            argv: ["/home/a b's/server", "stream", "generation-1", "--input"]
                .map(String::from)
                .into(),
        };
        assert_eq!(
            stream.command("generation-1").unwrap(),
            "exec '/home/a b'\\''s/server' 'stream' 'generation-1' '--input'"
        );
        assert!(stream.command("generation-2").is_err());
    }

    #[test]
    fn incompatible_version_and_missing_capability_are_reported() {
        let mut hello = Hello {
            version: 2,
            generation: "guest".into(),
            capabilities: vec!["snapshot".into()],
        };
        assert!(
            hello
                .require(&["snapshot"])
                .unwrap_err()
                .to_string()
                .contains("Incompatible")
        );
        hello.version = VERSION;
        assert!(hello.require(&["snapshot"]).is_ok());
        assert!(
            hello
                .require(&["launch"])
                .unwrap_err()
                .to_string()
                .contains("missing capability: launch")
        );
    }

    #[test]
    fn snapshot_rejects_duplicate_handles() {
        let snapshot: Snapshot = serde_json::from_value(json!({
            "windows": [{"handle": "generation-1"}, {"handle": "generation-1"}]
        }))
        .unwrap();
        assert!(snapshot.validate().is_err());
    }
}
