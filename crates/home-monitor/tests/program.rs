use std::fs;
use std::fs::File;
use std::net::TcpListener;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use tempfile::TempDir;

const BEFORE_ONE_PROGRAM: &str = include_str!("../../config/testdata/before-one-program.toml");
const LIMIT: Duration = Duration::from_secs(10);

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

fn finish(folder: &Path, command: &mut Command) -> Outcome {
    let path = folder.join("output.log");
    let log = File::create(&path).expect("log file");
    command
        .stdout(log.try_clone().expect("log handle"))
        .stderr(log);
    let mut running = Running(command.spawn().expect("program starts"));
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
