use std::collections::HashSet;
use std::env;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use domain::Thermometer;
use serde::Deserialize;
use serde::de::IgnoredAny;

use crate::ConfigError;

const PATH_ENV: &str = "HOME_MONITOR_CONFIG";
const DEFAULT_PATH: &str = "config.toml";
const DEFAULT_STATE_FILE: &str = "/alerter/alerts.json";
// Existing files may place the state under the folder the store now owns.
const STORE_DIR: &str = "/data";
const ALERTER_DIR: &str = "/alerter";
const DEFAULT_TOKEN_FILE: &str = "/tokens/garmin_tokens.json";
const DEFAULT_ARCHIVE_DIR: &str = "/archive/garmin";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    // Files written for the MQTT broker still have the section.
    mqtt: Option<IgnoredAny>,
    #[serde(default)]
    pub ble_collector: BleCollectorConfig,
    pub store: StoreConfig,
    pub dashboard: DashboardConfig,
    pub alerter: AlerterConfig,
    pub weather_collector: Option<WeatherCollectorConfig>,
    pub health_collector: Option<HealthCollectorConfig>,
    pub thermometers: Vec<Thermometer>,
}

// The `IgnoredAny` keys keep config files from before the single program valid.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BleCollectorConfig {
    http_listen: Option<IgnoredAny>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreConfig {
    http_listen: Option<IgnoredAny>,
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DashboardConfig {
    pub http_listen: SocketAddr,
    store_url: Option<IgnoredAny>,
    alerter_url: Option<IgnoredAny>,
    health_collector_url: Option<IgnoredAny>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlerterConfig {
    http_listen: Option<IgnoredAny>,
    pub ntfy_url: String,
    #[serde(default = "default_state_file")]
    state_file: PathBuf,
    health_collector_url: Option<IgnoredAny>,
}

fn default_state_file() -> PathBuf {
    PathBuf::from(DEFAULT_STATE_FILE)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeatherCollectorConfig {
    http_listen: Option<IgnoredAny>,
    pub latitude: f64,
    pub longitude: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthCollectorConfig {
    http_listen: Option<IgnoredAny>,
    #[serde(default = "default_token_file")]
    pub token_file: PathBuf,
    #[serde(default = "default_archive_dir")]
    pub archive_dir: PathBuf,
}

fn default_token_file() -> PathBuf {
    PathBuf::from(DEFAULT_TOKEN_FILE)
}

fn default_archive_dir() -> PathBuf {
    PathBuf::from(DEFAULT_ARCHIVE_DIR)
}

impl AlerterConfig {
    /// Where the alert state lives: a path under `/data` moves to `/alerter`.
    pub fn state_path(&self) -> PathBuf {
        self.state_file.strip_prefix(STORE_DIR).map_or_else(
            |_| self.state_file.clone(),
            |rest| Path::new(ALERTER_DIR).join(rest),
        )
    }
}

impl WeatherCollectorConfig {
    fn validate(&self) -> Result<(), ConfigError> {
        if !(-90.0..=90.0).contains(&self.latitude) {
            return Err(ConfigError::InvalidLatitude(self.latitude));
        }
        if !(-180.0..=180.0).contains(&self.longitude) {
            return Err(ConfigError::InvalidLongitude(self.longitude));
        }
        Ok(())
    }
}

impl FromStr for Config {
    type Err = ConfigError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let config: Self = toml::from_str(text)?;
        config.validate()?;
        Ok(config)
    }
}

impl Config {
    /// One line for each setting that no longer does what the file says.
    pub fn warnings(&self) -> Vec<String> {
        let weather = self.weather_collector.as_ref();
        let health = self.health_collector.as_ref();
        let keys = [
            (
                "ble_collector",
                "http_listen",
                self.ble_collector.http_listen,
            ),
            ("store", "http_listen", self.store.http_listen),
            ("dashboard", "store_url", self.dashboard.store_url),
            ("dashboard", "alerter_url", self.dashboard.alerter_url),
            (
                "dashboard",
                "health_collector_url",
                self.dashboard.health_collector_url,
            ),
            ("alerter", "http_listen", self.alerter.http_listen),
            (
                "alerter",
                "health_collector_url",
                self.alerter.health_collector_url,
            ),
            (
                "weather_collector",
                "http_listen",
                weather.and_then(|section| section.http_listen),
            ),
            (
                "health_collector",
                "http_listen",
                health.and_then(|section| section.http_listen),
            ),
        ];
        let mut warnings = Vec::new();
        if self.mqtt.is_some() {
            warnings.push("[mqtt] is ignored".to_owned());
        }
        warnings.extend(
            keys.into_iter()
                .filter(|(_, _, value)| value.is_some())
                .map(|(section, key, _)| format!("[{section}] {key} is ignored")),
        );
        let state_path = self.alerter.state_path();
        if state_path != self.alerter.state_file {
            warnings.push(format!(
                "[alerter] state_file {} is now {}",
                self.alerter.state_file.display(),
                state_path.display()
            ));
        }
        warnings
    }

    fn validate(&self) -> Result<(), ConfigError> {
        let mut macs = HashSet::new();
        let mut rooms = HashSet::new();
        for thermometer in &self.thermometers {
            if !macs.insert(thermometer.mac) {
                return Err(ConfigError::DuplicateMac(thermometer.mac));
            }
            if !rooms.insert(&thermometer.room) {
                return Err(ConfigError::DuplicateRoom(thermometer.room.clone()));
            }
        }
        if let Some(weather) = &self.weather_collector {
            weather.validate()?;
        }
        Ok(())
    }
}

/// Loads the file named by `HOME_MONITOR_CONFIG`, or `config.toml` when unset.
pub fn load() -> Result<Config, ConfigError> {
    let path = env::var_os(PATH_ENV).map_or_else(|| PathBuf::from(DEFAULT_PATH), PathBuf::from);
    load_from(&path)
}

fn load_from(path: &Path) -> Result<Config, ConfigError> {
    let text = fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_owned(),
        source,
    })?;
    text.parse().map_err(|source| ConfigError::InFile {
        path: path.to_owned(),
        source: Box::new(source),
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::ConfigError;

    use super::{Config, load_from};

    const EXAMPLE: &str = include_str!("../../../config.example.toml");

    const BEFORE_ONE_PROGRAM: &str = include_str!("../testdata/before-one-program.toml");

    const WEATHER_SECTION: &str = "[weather_collector]\n# Outdoor weather location (Open-Meteo), in decimal degrees.\nlatitude = 48.8566\nlongitude = 2.3522\n\n";

    const HEALTH_SECTION: &str = "[health_collector]\n# Garmin tokens come from `home-monitor health-collector login`.\n# archive_dir = \"/archive/garmin\"\n\n";

    fn example_without(section: &str) -> String {
        EXAMPLE.replace(section, "")
    }

    #[test]
    fn example_parses() {
        let config: Config = EXAMPLE.parse().expect("example is valid");
        let rooms: Vec<_> = config
            .thermometers
            .iter()
            .map(|thermometer| thermometer.room.as_str())
            .collect();
        assert_eq!(rooms, ["bedroom", "office", "living room"]);
        assert_eq!(config.store.data_dir, Path::new("/data"));
        assert_eq!(config.alerter.ntfy_url, "http://ntfy");
    }

    #[test]
    fn every_ignored_key_of_an_old_config_is_named_once() {
        let text = BEFORE_ONE_PROGRAM
            .replace(
                "store_url = \"http://store:8080\"\n",
                "store_url = \"http://store:8080\"\nalerter_url = \"http://other:9000\"\nhealth_collector_url = \"http://other:9000\"\n",
            )
            .replace(
                "ntfy_url = \"http://ntfy\"\n",
                "ntfy_url = \"http://ntfy\"\nhealth_collector_url = \"http://other:9000\"\n",
            );
        let config: Config = text.parse().expect("config is valid");
        assert_eq!(
            config.warnings(),
            [
                "[mqtt] is ignored",
                "[ble_collector] http_listen is ignored",
                "[store] http_listen is ignored",
                "[dashboard] store_url is ignored",
                "[dashboard] alerter_url is ignored",
                "[dashboard] health_collector_url is ignored",
                "[alerter] http_listen is ignored",
                "[alerter] health_collector_url is ignored",
                "[weather_collector] http_listen is ignored",
                "[health_collector] http_listen is ignored",
            ]
        );
    }

    #[test]
    fn an_mqtt_section_is_ignored_with_one_warning() {
        for section in [
            "[mqtt]\nhost = \"mosquitto\"\nport = 1883\n",
            "[mqtt]\nusername = \"home\"\n",
        ] {
            let text = format!("{EXAMPLE}\n{section}");
            let config: Config = text.parse().expect("config is valid");
            assert_eq!(config.warnings(), ["[mqtt] is ignored"]);
        }
    }

    #[test]
    fn the_example_has_no_ignored_setting() {
        let config: Config = EXAMPLE.parse().expect("example is valid");
        assert!(!EXAMPLE.contains("[ble_collector]"));
        assert_eq!(config.warnings(), Vec::<String>::new());
    }

    #[test]
    fn example_has_a_weather_location() {
        let config: Config = EXAMPLE.parse().expect("example is valid");
        let weather = config.weather_collector.expect("section is present");
        assert_eq!(weather.latitude, 48.8566);
        assert_eq!(weather.longitude, 2.3522);
    }

    #[test]
    fn example_has_a_health_collector_with_the_default_token_file() {
        let config: Config = EXAMPLE.parse().expect("example is valid");
        let health = config.health_collector.expect("section is present");
        assert_eq!(health.token_file, Path::new("/tokens/garmin_tokens.json"));
    }

    #[test]
    fn token_file_can_be_set() {
        let text = EXAMPLE.replace(
            "[health_collector]\n",
            "[health_collector]\ntoken_file = \"/var/garmin.json\"\n",
        );
        let config: Config = text.parse().expect("config is valid");
        let health = config.health_collector.expect("section is present");
        assert_eq!(health.token_file, Path::new("/var/garmin.json"));
    }

    #[test]
    fn example_has_the_default_archive_dir() {
        let config: Config = EXAMPLE.parse().expect("example is valid");
        let health = config.health_collector.expect("section is present");
        assert_eq!(health.archive_dir, Path::new("/archive/garmin"));
    }

    #[test]
    fn archive_dir_can_be_set() {
        let text = EXAMPLE.replace(
            "[health_collector]\n",
            "[health_collector]\narchive_dir = \"/mnt/garmin\"\n",
        );
        let config: Config = text.parse().expect("config is valid");
        let health = config.health_collector.expect("section is present");
        assert_eq!(health.archive_dir, Path::new("/mnt/garmin"));
    }

    #[test]
    fn health_section_is_optional() {
        let text = example_without(HEALTH_SECTION);
        let config: Config = text.parse().expect("config is valid");
        assert!(config.health_collector.is_none());
    }

    #[test]
    fn unknown_health_key_is_rejected() {
        let text = EXAMPLE.replace(
            "[health_collector]\n",
            "[health_collector]\nemail = \"a\"\n",
        );
        assert!(matches!(text.parse::<Config>(), Err(ConfigError::Parse(_))));
    }

    fn with_state_file(path: &str) -> Config {
        let text = EXAMPLE.replace(
            "ntfy_url = \"http://ntfy\"\n",
            &format!("ntfy_url = \"http://ntfy\"\nstate_file = \"{path}\"\n"),
        );
        text.parse().expect("config is valid")
    }

    #[test]
    fn state_path_defaults_to_the_alerter_volume() {
        let config: Config = EXAMPLE.parse().expect("example is valid");
        assert_eq!(
            config.alerter.state_path(),
            Path::new("/alerter/alerts.json")
        );
    }

    #[test]
    fn a_state_file_under_data_moves_to_the_alerter_volume() {
        let config = with_state_file("/data/x/a.json");
        assert_eq!(config.alerter.state_path(), Path::new("/alerter/x/a.json"));
        assert_eq!(
            config.warnings(),
            ["[alerter] state_file /data/x/a.json is now /alerter/x/a.json"]
        );
        for path in ["/var/a.json", "/database/a.json"] {
            let config = with_state_file(path);
            assert_eq!(config.alerter.state_path(), Path::new(path));
            assert_eq!(config.warnings(), Vec::<String>::new());
        }
    }

    #[test]
    fn example_sets_a_range_per_room() {
        let config: Config = EXAMPLE.parse().expect("example is valid");
        let ranges: Vec<_> = config
            .thermometers
            .iter()
            .map(|thermometer| {
                let range = thermometer.temperature_range.expect("range is set");
                (range.min(), range.max())
            })
            .collect();
        assert_eq!(ranges, [(18.0, 20.0), (19.0, 22.0), (19.0, 22.0)]);
    }

    #[test]
    fn range_is_optional() {
        let text = EXAMPLE.replace("min_temperature = 18.0\nmax_temperature = 20.0\n", "");
        let config: Config = text.parse().expect("config is valid");
        assert!(config.thermometers[0].temperature_range.is_none());
        assert!(config.thermometers[1].temperature_range.is_some());
    }

    #[test]
    fn invalid_ranges_are_rejected() {
        for text in [
            EXAMPLE.replace("min_temperature = 18.0\n", ""),
            EXAMPLE.replace("max_temperature = 20.0\n", ""),
            EXAMPLE.replace("min_temperature = 18.0", "min_temperature = 20.0"),
            EXAMPLE.replace("min_temperature = 18.0", "min_temperature = 25.0"),
            EXAMPLE.replace("min_temperature = 18.0", "min_temperature = nan"),
            EXAMPLE.replace("max_temperature = 20.0", "max_temperature = inf"),
            EXAMPLE.replace("min_temperature = 18.0", "minimum = 18.0"),
        ] {
            assert!(matches!(text.parse::<Config>(), Err(ConfigError::Parse(_))));
        }
    }

    #[test]
    fn weather_section_is_optional() {
        let text = example_without(WEATHER_SECTION);
        let config: Config = text.parse().expect("config is valid");
        assert!(config.weather_collector.is_none());
    }

    #[test]
    fn out_of_range_latitude_is_rejected() {
        for latitude in ["91", "-90.5", "nan"] {
            let text = EXAMPLE.replace("48.8566", latitude);
            assert!(matches!(
                text.parse::<Config>(),
                Err(ConfigError::InvalidLatitude(_))
            ));
        }
    }

    #[test]
    fn out_of_range_longitude_is_rejected() {
        for longitude in ["180.5", "-181", "nan"] {
            let text = EXAMPLE.replace("2.3522", longitude);
            assert!(matches!(
                text.parse::<Config>(),
                Err(ConfigError::InvalidLongitude(_))
            ));
        }
    }

    #[test]
    fn boundary_coordinates_are_accepted() {
        let text = EXAMPLE.replace("48.8566", "90").replace("2.3522", "-180");
        assert!(text.parse::<Config>().is_ok());
    }

    #[test]
    fn unknown_weather_key_is_rejected() {
        let text = EXAMPLE.replace("latitude = ", "altitude = 1\nlatitude = ");
        assert!(matches!(text.parse::<Config>(), Err(ConfigError::Parse(_))));
    }

    #[test]
    fn duplicate_mac_is_rejected() {
        let text = EXAMPLE.replace("A4:C1:38:E1:6F:B2", "A4:C1:38:1C:02:76");
        assert!(matches!(
            text.parse::<Config>(),
            Err(ConfigError::DuplicateMac(_))
        ));
    }

    #[test]
    fn duplicate_room_is_rejected() {
        let text = EXAMPLE.replace("\"office\"", "\"bedroom\"");
        assert!(matches!(
            text.parse::<Config>(),
            Err(ConfigError::DuplicateRoom(_))
        ));
    }

    #[test]
    fn malformed_values_are_rejected() {
        for text in [
            EXAMPLE.replace("A4:C1:38:E1:6F:B2", "not-a-mac"),
            EXAMPLE.replace("\"office\"", "\"\""),
            format!("unknown = 1\n{EXAMPLE}"),
            example_without("data_dir = \"/data\"\n"),
            example_without(
                "[alerter]\n# The ntfy topic is a secret: set NTFY_TOPIC in .env.\nntfy_url = \"http://ntfy\"\n\n",
            ),
        ] {
            assert!(matches!(text.parse::<Config>(), Err(ConfigError::Parse(_))));
        }
    }

    #[test]
    fn load_reports_the_path() {
        let missing = Path::new("/nonexistent/config.toml");
        let error = load_from(missing).expect_err("file is missing");
        assert!(matches!(error, ConfigError::Read { .. }));
        assert!(error.to_string().contains("/nonexistent/config.toml"));
    }

    #[test]
    fn load_reads_a_file() {
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config.example.toml");
        assert_eq!(load_from(&example).expect("loads").thermometers.len(), 3);
    }

    #[test]
    fn invalid_file_names_the_path() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let error = load_from(&manifest).expect_err("not a config");
        assert!(matches!(error, ConfigError::InFile { .. }));
        assert!(error.to_string().contains("Cargo.toml"));
    }
}
