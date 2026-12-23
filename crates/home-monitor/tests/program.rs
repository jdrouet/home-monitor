use std::fs;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use tempfile::TempDir;

const BEFORE_ONE_PROGRAM: &str = include_str!("../../config/testdata/before-one-program.toml");
const LIMIT: Duration = Duration::from_secs(10);
/// Longer than the dashboard's read limit, so that its 502 arrives.
const ANSWER: Duration = Duration::from_secs(6);

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // Both fail when the child has already been reaped.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Outcome {
    status: ExitStatus,
    output: String,
}

/// The program with `config` in `folder`, and no topic or system bus.
fn program(folder: &Path, config: &str) -> Command {
    let path = folder.join("config.toml");
    fs::write(&path, config).expect("config is written");
    // Read at run time: a shell `RUSTC_WRAPPER` drops the hyphenated name from `env!`.
    let binary = std::env::var_os("CARGO_BIN_EXE_home-monitor").expect("cargo names the binary");
    let mut command = Command::new(binary);
    command
        .env("HOME_MONITOR_CONFIG", path)
        .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent")
        .env("NO_COLOR", "1")
        .env_remove("NTFY_TOPIC")
        .env_remove("RUST_LOG")
        .stdin(Stdio::null());
    command
}

/// Spawns the program with its output in the returned file.
fn start(folder: &Path, command: &mut Command) -> (Running, PathBuf) {
    let path = folder.join("output.log");
    let log = File::create(&path).expect("log file");
    command
        .stdout(log.try_clone().expect("log handle"))
        .stderr(log);
    (Running(command.spawn().expect("program starts")), path)
}

fn finish(folder: &Path, command: &mut Command) -> Outcome {
    let (mut running, path) = start(folder, command);
    let deadline = Instant::now() + LIMIT;
    loop {
        let status = running.0.try_wait().expect("child can be waited for");
        let output = fs::read_to_string(&path).expect("log reads");
        if let Some(status) = status {
            return Outcome { status, output };
        }
        assert!(Instant::now() < deadline, "still running:\n{output}");
        sleep(Duration::from_millis(50));
    }
}

/// A config with neither a weather nor a Garmin section: nothing leaves the host.
fn local_config(folder: &Path) -> String {
    // Bound then dropped, so nothing answers on it.
    let closed = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("free port")
        .port();
    let data = folder.display();
    format!(
        "thermometers = []\n\
         [mqtt]\nhost = \"127.0.0.1\"\nport = {closed}\n\
         [store]\ndata_dir = \"{data}/store\"\n\
         [dashboard]\nhttp_listen = \"127.0.0.1:0\"\n\
         [alerter]\nntfy_url = \"http://127.0.0.1:{closed}\"\nstate_file = \"{data}/alerts.json\"\n"
    )
}

fn assert_both_parts_are_skipped(output: &str) {
    for part in ["weather-collector", "health-collector"] {
        assert!(output.contains(&format!("skipping {part}")), "{output}");
    }
}

#[test]
fn an_old_config_is_warned_about_and_a_taken_dashboard_port_is_named() {
    let folder = TempDir::new().expect("temp folder");
    let held = TcpListener::bind("127.0.0.1:0").expect("binds");
    let address = held.local_addr().expect("address").to_string();
    let config = BEFORE_ONE_PROGRAM.replace(
        "[dashboard]\nhttp_listen = \"0.0.0.0:8080\"",
        &format!("[dashboard]\nhttp_listen = \"{address}\""),
    );
    assert!(config.contains(&address));
    let outcome = finish(folder.path(), &mut program(folder.path(), &config));
    let output = outcome.output;
    assert_eq!(output.matches("is ignored").count(), 6, "{output}");
    assert!(
        output.contains(&format!("dashboard: cannot listen on {address}")),
        "{output}"
    );
    assert!(!outcome.status.success(), "{output}");
}

#[test]
fn a_missing_topic_names_the_alerter_and_exits_despite_a_silent_system_bus() {
    let folder = TempDir::new().expect("temp folder");
    let socket = folder.path().join("bus.sock");
    let _silent = UnixListener::bind(&socket).expect("binds");
    let mut command = program(folder.path(), &local_config(folder.path()));
    command.env(
        "DBUS_SYSTEM_BUS_ADDRESS",
        format!("unix:path={}", socket.display()),
    );
    let outcome = finish(folder.path(), &mut command);
    let output = outcome.output;
    assert!(output.contains("alerter: NTFY_TOPIC"), "{output}");
    assert_both_parts_are_skipped(&output);
    assert!(!outcome.status.success(), "{output}");
}

#[test]
fn an_unreachable_system_bus_names_the_ble_collector() {
    let folder = TempDir::new().expect("temp folder");
    let mut command = program(folder.path(), &local_config(folder.path()));
    command.env("NTFY_TOPIC", "SENTINEL_TOPIC");
    let outcome = finish(folder.path(), &mut command);
    let output = outcome.output;
    assert!(output.contains("ble-collector: "), "{output}");
    assert_both_parts_are_skipped(&output);
    assert!(!output.contains("SENTINEL_TOPIC"), "{output}");
    assert!(!outcome.status.success(), "{output}");
}

#[test]
fn login_prompts_without_starting_any_part() {
    let folder = TempDir::new().expect("temp folder");
    let config = format!(
        "{}[health_collector]\ntoken_file = \"{}/tokens.json\"\n",
        local_config(folder.path()),
        folder.path().display()
    );
    let mut command = program(folder.path(), &config);
    command.args(["health-collector", "login"]);
    let outcome = finish(folder.path(), &mut command);
    let output = outcome.output;
    assert!(output.contains("Garmin email: "), "{output}");
    for part in [
        "ble-collector",
        "store",
        "dashboard",
        "alerter",
        "weather-collector",
        "health-collector",
    ] {
        assert!(!output.contains(&format!("{part}: ")), "{output}");
    }
    assert!(!outcome.status.success(), "{output}");
}

#[test]
fn an_unknown_argument_prints_the_usage() {
    let folder = TempDir::new().expect("temp folder");
    let mut command = program(folder.path(), &local_config(folder.path()));
    command.arg("bogus").env("RUST_LOG", "off");
    let outcome = finish(folder.path(), &mut command);
    let output = outcome.output;
    assert!(
        output.contains("usage: home-monitor [health-collector login]"),
        "{output}"
    );
    assert!(!outcome.status.success(), "{output}");
}

/// The ports of the TCP sockets on which `pid` listens.
fn listening_ports(pid: u32) -> Vec<u16> {
    let sockets: Vec<String> = fs::read_dir(format!("/proc/{pid}/fd"))
        .expect("the descriptors of the child")
        // A descriptor may close while the folder is read.
        .filter_map(|entry| fs::read_link(entry.ok()?.path()).ok())
        .filter_map(|link| {
            let inode = link.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?;
            Some(inode.to_owned())
        })
        .collect();
    let mut ports = Vec::new();
    for table in ["tcp", "tcp6"] {
        let rows = match fs::read_to_string(format!("/proc/{pid}/net/{table}")) {
            // A host without IPv6 has no `tcp6` table.
            Err(error) if table == "tcp6" && error.kind() == io::ErrorKind::NotFound => {
                String::new()
            }
            rows => rows.expect("socket table"),
        };
        for row in rows.lines().skip(1) {
            let fields: Vec<&str> = row.split_whitespace().collect();
            // State 0A is LISTEN.
            if fields[3] == "0A" && sockets.iter().any(|inode| inode == fields[9]) {
                let (_, port) = fields[1].rsplit_once(':').expect("address:port");
                ports.push(u16::from_str_radix(port, 16).expect("hexadecimal port"));
            }
        }
    }
    ports
}

/// The status of `GET path`.
fn get(port: u16, path: &str) -> io::Result<u16> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, ANSWER)?;
    stream.set_read_timeout(Some(ANSWER))?;
    stream.set_write_timeout(Some(ANSWER))?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer)?;
    let status = String::from_utf8_lossy(&answer)
        .split_whitespace()
        .nth(1)
        .and_then(|status| status.parse().ok());
    status.ok_or_else(|| io::Error::other("no status line"))
}

#[test]
fn only_the_dashboard_port_is_open() {
    let folder = TempDir::new().expect("temp folder");
    let socket = folder.path().join("bus.sock");
    let _silent = UnixListener::bind(&socket).expect("binds");
    let config = format!(
        "{}[health_collector]\ntoken_file = \"{data}/tokens.json\"\narchive_dir = \"{data}/archive\"\n",
        local_config(folder.path()),
        data = folder.path().display()
    );
    let mut command = program(folder.path(), &config);
    command.env("NTFY_TOPIC", "SENTINEL_TOPIC").env(
        "DBUS_SYSTEM_BUS_ADDRESS",
        format!("unix:path={}", socket.display()),
    );
    let (mut running, log) = start(folder.path(), &mut command);
    let pid = running.0.id();
    let output = || fs::read_to_string(&log).expect("log reads");
    // Ends well before the first Garmin pull, 60 s after the start.
    let deadline = Instant::now() + LIMIT;
    let wait = || {
        assert!(Instant::now() < deadline, "not ready:\n{}", output());
        sleep(Duration::from_millis(50));
    };

    let mut listening = || {
        if let Some(status) = running.0.try_wait().expect("child can be waited for") {
            panic!("exited with {status}:\n{}", output());
        }
        listening_ports(pid)
    };

    // The dashboard listens first.
    let port = loop {
        if let Some(&port) = listening().first() {
            break port;
        }
        wait();
    };
    loop {
        match get(port, "/alerts") {
            Ok(200) => break,
            Ok(502) => {}
            Ok(status) => panic!("/alerts answered {status}:\n{}", output()),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionRefused
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                ) => {}
            Err(error) => panic!("/alerts: {error}:\n{}", output()),
        }
        wait();
    }
    for path in ["/", "/history", "/health", "/imports", "/healthz"] {
        let status = get(port, path).expect("the page answers");
        assert_eq!(status, 200, "{path}:\n{}", output());
    }
    assert_eq!(listening(), [port], "{}", output());
}

#[test]
fn an_unusable_data_folder_names_the_store() {
    let folder = TempDir::new().expect("temp folder");
    fs::write(folder.path().join("file"), "").expect("file is written");
    let config = local_config(folder.path()).replace("/store\"", "/file/store\"");
    let outcome = finish(folder.path(), &mut program(folder.path(), &config));
    let output = outcome.output;
    assert!(output.contains("Error: store: "), "{output}");
    assert!(!outcome.status.success(), "{output}");
}
