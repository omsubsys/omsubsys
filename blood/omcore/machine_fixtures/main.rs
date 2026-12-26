//! Writes the profile files the Blood tests read, using `omsubsys_core::machine`
//! itself, and records which hand-written inputs the Rust client accepts.
use omsubsys_core::{
    host::Host,
    host_model::ResolvedEndpoint,
    machine::{self, Machine, MachineConnection, VmSpecs},
    platform::{Platform, SshMode},
};
use std::{fs, io, path::{Path, PathBuf}, process::Command};

/// Only `write_atomic` is used by `machine::save`.
struct Writer;

impl Platform for Writer {
    fn token(&self) -> io::Result<String> {
        unreachable!()
    }
    fn ssh_command(&self, _: &Host, _: SshMode) -> Command {
        unreachable!()
    }
    fn ssh_endpoint_command(&self, _: &ResolvedEndpoint, _: SshMode) -> Command {
        unreachable!()
    }
    fn vm_ssh_directory(&self) -> PathBuf {
        unreachable!()
    }
    fn config_path(&self) -> PathBuf {
        unreachable!()
    }
    fn write_atomic(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
        fs::write(path, contents)
    }
    fn create_private_dir(&self, _: &Path) -> io::Result<()> {
        unreachable!()
    }
    fn private_file(&self, _: &Path, _: &fs::Metadata) -> bool {
        unreachable!()
    }
}

fn vm(name: &str, workspace: Option<&str>, user: &str, port: u16, unattended: bool, specs: VmSpecs) -> Machine {
    Machine {
        name: name.into(),
        connection: MachineConnection::Vm {
            workspace: workspace.map(Into::into),
            user: user.into(),
            port,
            unattended,
            specs,
        },
    }
}

const W1: &str = "0123456789abcdef0123456789abcdef";
const W2: &str = "fedcba9876543210fedcba9876543210";

/// The same list `machine_tests.blood` builds.
fn machines() -> Vec<Machine> {
    vec![
        Machine::from_host(&Host::parse("studio").unwrap()),
        Machine {
            name: "Büro \"Linux\" \\ 日本\t\u{1}\u{1f}\u{7f}\u{2028}/".into(),
            connection: MachineConnection::Remote { destination: "user@backup".into() },
        },
        vm("Omarchy", Some(W1), "guest", 2222, true, VmSpecs { cpus: Some(4), memory_gib: Some(6), disk_gib: Some(128) }),
        vm("Partial", Some(W2), "", 65535, false, VmSpecs { memory_gib: Some(8), ..Default::default() }),
        Machine::from_host(&Host::parse("vm://legacy:2200").unwrap()),
    ]
}

/// Inputs a hand edit or another version could leave behind.
const CASES: &[(&str, &str)] = &[
    ("minimal_vm", r#"[{"name":"Old","kind":"vm","user":"","port":2222}]"#),
    ("null_workspace", r#"[{"name":"Old","kind":"vm","workspace":null,"user":"","port":2222}]"#),
    ("null_specs_values", r#"[{"name":"a","kind":"vm","user":"u","port":1,"specs":{"cpus":null}}]"#),
    ("port_zero", r#"[{"name":"a","kind":"vm","user":"u","port":0}]"#),
    ("empty_names", r#"[{"name":"","kind":"remote","destination":""}]"#),
    ("unknown_fields", r#"[{"name":"a","kind":"remote","destination":"h","colour":"red","nested":{"x":[1,2]}}]"#),
    ("unknown_vm_and_specs_fields", r#"[{"name":"a","kind":"vm","user":"u","port":22,"gpu":true,"specs":{"cpus":2,"gpus":1}}]"#),
    ("remote_with_vm_field", r#"[{"name":"a","kind":"remote","destination":"h","port":"text"}]"#),
    ("surrounding_space", " \n[]\n "),
    ("empty_file", ""),
    ("truncated", r#"[{"name":"a","kind":"remote","destina"#),
    ("trailing_garbage", "[] x"),
    ("trailing_comma", r#"[{"name":"a","kind":"remote","destination":"h"},]"#),
    ("not_a_list", r#"{"machines":[]}"#),
    ("byte_order_mark", "\u{feff}[]"),
    ("missing_name", r#"[{"kind":"remote","destination":"h"}]"#),
    ("null_name", r#"[{"name":null,"kind":"remote","destination":"h"}]"#),
    ("missing_kind", r#"[{"name":"a","destination":"h"}]"#),
    ("unknown_kind", r#"[{"name":"a","kind":"cloud","destination":"h"}]"#),
    ("missing_destination", r#"[{"name":"a","kind":"remote"}]"#),
    ("missing_user", r#"[{"name":"a","kind":"vm","port":22}]"#),
    ("missing_port", r#"[{"name":"a","kind":"vm","user":"u"}]"#),
    ("port_too_large", r#"[{"name":"a","kind":"vm","user":"u","port":65536}]"#),
    ("port_negative", r#"[{"name":"a","kind":"vm","user":"u","port":-1}]"#),
    ("port_float", r#"[{"name":"a","kind":"vm","user":"u","port":22.0}]"#),
    ("port_exponent", r#"[{"name":"a","kind":"vm","user":"u","port":1e3}]"#),
    ("port_string", r#"[{"name":"a","kind":"vm","user":"u","port":"22"}]"#),
    ("unattended_null", r#"[{"name":"a","kind":"vm","user":"u","port":22,"unattended":null}]"#),
    ("specs_null", r#"[{"name":"a","kind":"vm","user":"u","port":22,"specs":null}]"#),
    ("cpus_too_large", r#"[{"name":"a","kind":"vm","user":"u","port":22,"specs":{"cpus":4294967296}}]"#),
    ("workspace_number", r#"[{"name":"a","kind":"vm","workspace":1,"user":"u","port":22}]"#),
    ("duplicate_name", r#"[{"name":"a","name":"b","kind":"remote","destination":"h"}]"#),
    ("lone_surrogate", r#"[{"name":"\ud800","kind":"remote","destination":"h"}]"#),
    ("raw_control_character", "[{\"name\":\"a\tb\",\"kind\":\"remote\",\"destination\":\"h\"}]"),
    ("escapes", r#"[{"name":"\u00fc\ud83d\ude00\/\b\f\r\n","kind":"remote","destination":"h"}]"#),
    ("duplicate_unknown", r#"[{"name":"a","kind":"remote","destination":"h","x":1,"x":2}]"#),
    ("duplicate_specs_field", r#"[{"name":"a","kind":"vm","user":"u","port":22,"specs":{"cpus":1,"cpus":2}}]"#),
    ("leading_zero", r#"[{"name":"a","kind":"vm","user":"u","port":022}]"#),
    ("empty_workspace", r#"[{"name":"a","kind":"vm","workspace":"","user":"u","port":22}]"#),
    ("duplicate_port", r#"[{"name":"a","kind":"vm","user":"u","port":22,"port":23}]"#),
];

fn main() {
    let out = PathBuf::from(std::env::args_os().nth(1).expect("output directory"));
    fs::create_dir_all(&out).unwrap();
    machine::save(&Writer, &out.join("machines.json"), &machines()).unwrap();
    machine::save(&Writer, &out.join("empty.json"), &[]).unwrap();
    let mut verdicts = String::new();
    let scratch = out.join("case.json");
    for (name, input) in CASES {
        fs::write(&scratch, input).unwrap();
        let verdict = match machine::load(&scratch) {
            Ok(saved) => format!("accept {}", serde_json::to_string(&saved).unwrap()),
            Err(_) => "reject".into(),
        };
        verdicts.push_str(&format!("{name}\t{verdict}\t{}\n", serde_json::to_string(input).unwrap()));
    }
    fs::remove_file(scratch).unwrap();
    fs::write(out.join("cases.tsv"), verdicts).unwrap();
    // Every argument after the first is a file the Blood client wrote.
    for path in std::env::args_os().skip(2) {
        let saved = machine::load(Path::new(&path)).expect("the Rust client reads a Blood file");
        println!("{}", serde_json::to_string(&saved).unwrap());
    }
}
