//! Command-line parsing for the console-free viewer executable.

use crate::geometry::PixelSize;
use crate::taskbar::ViewerIdentity;
use omsubsys_core::Host;
use std::time::Duration;

pub const USAGE: &str = "\
omsubsys-viewer - native Windows viewer host for remote application windows

USAGE:
    omsubsys-viewer [OPTIONS]

Without --synthetic no streams are configured and the viewer exits cleanly.

OPTIONS:
    --synthetic            Open a local synthetic frame stream (demo/testing)
    --windows <N>          Synthetic windows to open (1-16, default 1)
    --frames <N>           Synthetic frames per window (0-1000000, default 90)
    --frame-width <PIXELS> Synthetic frame width (1-8192, default 640)
    --frame-height <PIXELS> Synthetic frame height (1-8192, default 360)
    --hide-cycle           Hide synthetic windows briefly, then map them again
    --machine-id <ID>      Machine identity for taskbar grouping and single instance
    --app-id <ID>          Remote desktop app id (required for real apps)
    --app-name <NAME>      Remote app display name for taskbar/Alt-Tab surfaces
    --host <DEST>          SSH destination or vm://user:port for a direct launch
                           (otherwise the saved machine for --machine-id is used)
    -h, --help             Print this help
    -V, --version          Print the version
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunOptions {
    pub synthetic: bool,
    pub synthetic_windows: u32,
    pub synthetic_frames: u32,
    pub frame_size: PixelSize,
    pub hide_cycle: bool,
    /// Per-app taskbar/control identity; configured for real apps and
    /// defaulted for the synthetic demo so the control channel is exercised.
    pub identity: Option<ViewerIdentity>,
    /// Optional SSH/VM host destination for a real launch. When absent the
    /// viewer looks up the saved machine matching `identity.machine_identity`.
    pub host: Option<String>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            synthetic: false,
            synthetic_windows: 1,
            synthetic_frames: 90,
            frame_size: PixelSize::new(640, 360),
            hide_cycle: false,
            identity: None,
            host: None,
        }
    }
}

impl RunOptions {
    pub const SYNTHETIC_INTERVAL: Duration = Duration::from_millis(33);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliAction {
    Run(RunOptions),
    Help,
    Version,
}

pub fn parse_args<I>(args: I) -> Result<CliAction, String>
where
    I: IntoIterator<Item = String>,
{
    let mut options = RunOptions::default();
    let mut synthetic_flags_used = false;
    let mut machine_id: Option<String> = None;
    let mut app_id: Option<String> = None;
    let mut app_name: Option<String> = None;
    let mut host: Option<String> = None;
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(CliAction::Help),
            "-V" | "--version" => return Ok(CliAction::Version),
            "--synthetic" => options.synthetic = true,
            "--hide-cycle" => {
                options.hide_cycle = true;
                synthetic_flags_used = true;
            }
            "--windows" => {
                let value = next_value(&mut iter, "--windows")?;
                options.synthetic_windows = parse_u32(&value, "--windows", 1, 16)?;
                synthetic_flags_used = true;
            }
            "--frames" => {
                let value = next_value(&mut iter, "--frames")?;
                options.synthetic_frames = parse_u32(&value, "--frames", 0, 1_000_000)?;
                synthetic_flags_used = true;
            }
            "--frame-width" => {
                let value = next_value(&mut iter, "--frame-width")?;
                options.frame_size.width = parse_u32(&value, "--frame-width", 1, 8192)?;
                synthetic_flags_used = true;
            }
            "--frame-height" => {
                let value = next_value(&mut iter, "--frame-height")?;
                options.frame_size.height = parse_u32(&value, "--frame-height", 1, 8192)?;
                synthetic_flags_used = true;
            }
            "--machine-id" => machine_id = Some(next_value(&mut iter, "--machine-id")?),
            "--app-id" => app_id = Some(next_value(&mut iter, "--app-id")?),
            "--app-name" => app_name = Some(next_value(&mut iter, "--app-name")?),
            "--host" => {
                let value = next_value(&mut iter, "--host")?;
                Host::parse(&value).map_err(|error| format!("invalid --host: {error}"))?;
                host = Some(value);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if synthetic_flags_used && !options.synthetic {
        return Err("synthetic stream options require --synthetic".into());
    }
    if machine_id.is_some() || app_id.is_some() || app_name.is_some() {
        let machine_id = machine_id.ok_or("--app-id requires --machine-id")?;
        let app_id = app_id.ok_or("--machine-id requires --app-id")?;
        let identity = ViewerIdentity::new(machine_id, app_id, app_name)
            .map_err(|error| format!("invalid identity option: {error}"))?;
        options.identity = Some(identity);
    }
    if host.is_some() && options.identity.is_none() {
        return Err("--host requires --app-id and --machine-id".into());
    }
    if host.is_some() && options.synthetic {
        return Err("--host cannot be used with --synthetic".into());
    }
    options.host = host;
    Ok(CliAction::Run(options))
}

fn next_value<I>(iter: &mut I, flag: &str) -> Result<String, String>
where
    I: Iterator<Item = String>,
{
    iter.next()
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn parse_u32(value: &str, flag: &str, min: u32, max: u32) -> Result<u32, String> {
    let parsed: u32 = value
        .parse()
        .map_err(|_| format!("invalid value for {flag}: {value}"))?;
    if !(min..=max).contains(&parsed) {
        return Err(format!(
            "value for {flag} must be between {min} and {max}, got {parsed}"
        ));
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<CliAction, String> {
        parse_args(args.iter().map(|arg| (*arg).to_owned()))
    }

    #[test]
    fn no_arguments_runs_without_streams() {
        let action = parse(&[]).expect("valid");
        let CliAction::Run(options) = action else {
            panic!("expected run");
        };
        assert!(!options.synthetic);
        assert_eq!(options, RunOptions::default());
    }

    #[test]
    fn synthetic_flags_parse_in_any_order() {
        let action = parse(&[
            "--frames",
            "12",
            "--synthetic",
            "--windows",
            "2",
            "--frame-width",
            "320",
            "--frame-height=240",
        ]);
        // `--flag=value` is not supported; verify explicit error below.
        assert!(action.is_err());

        let action = parse(&[
            "--frames",
            "12",
            "--synthetic",
            "--windows",
            "2",
            "--frame-width",
            "320",
            "--frame-height",
            "240",
            "--hide-cycle",
        ])
        .expect("valid");
        assert_eq!(
            action,
            CliAction::Run(RunOptions {
                synthetic: true,
                synthetic_windows: 2,
                synthetic_frames: 12,
                frame_size: PixelSize::new(320, 240),
                hide_cycle: true,
                identity: None,
                host: None,
            })
        );
    }

    #[test]
    fn help_and_version_short_circuit() {
        assert_eq!(parse(&["--help"]), Ok(CliAction::Help));
        assert_eq!(parse(&["-h"]), Ok(CliAction::Help));
        assert_eq!(parse(&["--version"]), Ok(CliAction::Version));
        assert_eq!(parse(&["-V"]), Ok(CliAction::Version));
    }

    #[test]
    fn synthetic_only_flags_require_synthetic() {
        let error = parse(&["--frames", "10"]).expect_err("must fail");
        assert!(error.contains("require --synthetic"));
        let error = parse(&["--windows", "2"]).expect_err("must fail");
        assert!(error.contains("require --synthetic"));
    }

    #[test]
    fn invalid_values_and_unknown_flags_are_rejected() {
        assert!(parse(&["--synthetic", "--windows", "0"]).is_err());
        assert!(parse(&["--synthetic", "--windows", "17"]).is_err());
        assert!(parse(&["--synthetic", "--frames", "-1"]).is_err());
        assert!(parse(&["--synthetic", "--frames", "many"]).is_err());
        assert!(parse(&["--synthetic", "--frame-width", "0"]).is_err());
        assert!(parse(&["--synthetic", "--frame-height", "9000"]).is_err());
        assert!(parse(&["--synthetic", "--windows"]).is_err());
        assert!(parse(&["--bogus"]).is_err());
        assert!(parse(&["--frame-width=320"]).is_err());
    }

    #[test]
    fn host_flag_requires_a_real_app_identity() {
        let action = parse(&[
            "--machine-id",
            "ssh:user@studio",
            "--app-id",
            "paint.desktop",
            "--host",
            "user@studio",
        ])
        .expect("valid launch");
        let CliAction::Run(options) = action else {
            panic!("expected run");
        };
        assert_eq!(options.host.as_deref(), Some("user@studio"));
        assert!(!options.synthetic);
        assert!(parse(&["--host", "studio"]).is_err());
        assert!(
            parse(&[
                "--synthetic",
                "--machine-id",
                "studio",
                "--app-id",
                "app.desktop",
                "--host",
                "studio"
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "--machine-id",
                "studio",
                "--app-id",
                "app.desktop",
                "--host",
                "-bad"
            ])
            .is_err()
        );
    }

    #[test]
    fn identity_flags_parse_and_validate_together() {
        let action = parse(&[
            "--machine-id",
            "studio",
            "--app-id",
            "firefox.desktop",
            "--app-name",
            "Firefox",
        ])
        .expect("valid");
        let CliAction::Run(options) = action else {
            panic!("expected run");
        };
        assert_eq!(
            options.identity,
            Some(ViewerIdentity::new("studio", "firefox.desktop", Some("Firefox".into())).unwrap())
        );
        assert!(parse(&["--app-id", "firefox.desktop"]).is_err());
        assert!(parse(&["--machine-id", "studio"]).is_err());
        assert!(parse(&["--machine-id", "studio", "--app-id", "bad\napp"]).is_err());
        assert!(
            parse(&[
                "--machine-id",
                "studio",
                "--app-id",
                "app",
                "--app-name",
                ""
            ])
            .is_err()
        );
    }
}
