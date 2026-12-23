//! SolarOptimizer.toml. A missing file is written with the defaults; a broken one is reported and ignored.
use std::{collections::BTreeMap, fs, path::Path};

use serde::Deserialize;

const DEFAULT_CONFIG: &str = include_str!("../SolarOptimizer.toml");

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Config {
    pub general: General,
    pub fixes: Fixes,
    pub upscaler: Upscaler,
    pub bench: Bench,
    pub profile: Profile,
    pub preset: Preset,
    pub console: Console,
    #[serde(rename = "CVars")]
    pub cvars: BTreeMap<String, toml::Value>,
}

#[derive(Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct General {
    pub enabled: bool,
    /// "Console", "Code" or "Ini": the priority the fixes and [CVars] are set with.
    pub priority: String,
    pub report: bool,
    pub drop_log: bool,
}

impl Default for General {
    fn default() -> Self {
        Self { enabled: true, priority: "Console".into(), report: true, drop_log: true }
    }
}

#[derive(Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Fixes {
    pub streaming_time_slicing: bool,
    #[serde(rename = "SDFReadback")]
    pub sdf_readback: bool,
    pub debug_name_lookups: bool,
    pub memory_release: bool,
    pub message_polling: bool,
    pub cloth_cooking: bool,
    pub file_reading: bool,
    pub loading_wait: bool,
    pub loading_budget: bool,
    #[serde(rename = "RHIThread")]
    pub rhi_thread: bool,
}

impl Default for Fixes {
    fn default() -> Self {
        Self {
            streaming_time_slicing: true,
            sdf_readback: true,
            debug_name_lookups: true,
            memory_release: true,
            message_polling: true,
            cloth_cooking: true,
            file_reading: true,
            loading_wait: true,
            loading_budget: true,
            rhi_thread: true,
        }
    }
}

#[derive(Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Upscaler {
    pub enabled: bool,
    pub screen_percentage: f32,
    pub sharpen: f32,
}

impl Default for Upscaler {
    fn default() -> Self {
        Self { enabled: false, screen_percentage: 77.0, sharpen: 0.5 }
    }
}

#[derive(Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Bench {
    /// 0 is off.
    pub stats_every_seconds: f64,
    pub uncap: bool,
    /// "r.Name=value" or the key of a fix, one or a list; empty is off.
    #[serde(deserialize_with = "one_or_many")]
    pub compare: Vec<String>,
    pub compare_seconds: f64,
    /// Turns per entry of a list; 0 stays with the first entry.
    pub compare_turns: u32,
    pub compare_after_seconds: f64,
}

/// How a console variable's value is meant: kept exactly, or as a limit on one side.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Exact,
    AtLeast,
    AtMost,
}

#[derive(Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Preset {
    /// "Original", "Balanced" or "Performance".
    pub name: String,
}

impl Default for Preset {
    fn default() -> Self {
        Self { name: "Original".into() }
    }
}

impl Preset {
    /// The limits of the preset: variable, side, value. `None` for a name that isn't a preset.
    pub fn limits(&self) -> Option<Vec<(&'static str, Kind, f32)>> {
        use Kind::{AtLeast, AtMost};
        match self.name.to_ascii_lowercase().as_str() {
            "original" | "" => Some(Vec::new()),
            "balanced" => Some(vec![("r.Shadow.RadiusThreshold", AtLeast, 0.03), ("r.Shadow.DistanceScale", AtMost, 0.8)]),
            "performance" => Some(vec![
                ("r.Shadow.RadiusThreshold", AtLeast, 0.05),
                ("r.Shadow.DistanceScale", AtMost, 0.6),
                ("r.Shadow.CSM.MaxCascades", AtMost, 2.0),
                // -1 is "what the level asks for", so this one is not a limit.
                ("r.AmbientOcclusionLevels", Kind::Exact, 0.0),
            ]),
            _ => None,
        }
    }
}

/// A string or a list of strings.
fn one_or_many<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        One(String),
        Many(Vec<String>),
    }
    Ok(match Either::deserialize(deserializer)? {
        Either::One(one) if one.trim().is_empty() => Vec::new(),
        Either::One(one) => vec![one],
        Either::Many(many) => many,
    })
}

impl Default for Bench {
    fn default() -> Self {
        Self { stats_every_seconds: 0.0, uncap: false, compare: Vec::new(), compare_seconds: 4.0, compare_turns: 0, compare_after_seconds: 100.0 }
    }
}

impl Bench {
    /// What `Uncap` sets: no frame limit and no vsync, so the numbers show what the machine can do.
    pub fn cvars(&self) -> Vec<(String, String)> {
        if !self.uncap {
            return Vec::new();
        }
        vec![("t.MaxFPS".into(), "0".into()), ("r.VSync".into(), "0".into())]
    }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Console {
    pub commands: Vec<String>,
}

#[derive(Deserialize, Clone)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Profile {
    pub enabled: bool,
    pub start_after_seconds: f64,
    pub seconds: f64,
    pub samples_per_second: f64,
    pub threads: usize,
    pub ticks: bool,
    pub drops: bool,
    pub dump: bool,
}

impl Default for Profile {
    fn default() -> Self {
        Self { enabled: false, start_after_seconds: 100.0, seconds: 60.0, samples_per_second: 500.0, threads: 10, ticks: true, drops: false, dump: false }
    }
}

impl Upscaler {
    /// The console variables that turn the engine's temporal upsampling on (Unreal Engine 4.25).
    pub fn cvars(&self) -> Vec<(String, String)> {
        if !self.enabled {
            return Vec::new();
        }
        let percentage = self.screen_percentage.clamp(50.0, 100.0);
        let sharpen = self.sharpen.clamp(0.0, 2.0);
        vec![
            // Without it a lower r.ScreenPercentage is stretched by a plain filter after anti-aliasing.
            ("r.TemporalAA.Upsampling".into(), "1".into()),
            ("r.ScreenPercentage".into(), format!("{percentage}")),
            ("r.Tonemapper.Sharpen".into(), format!("{sharpen}")),
            // The game anti-aliases with FXAA (1), and only temporal anti-aliasing (2) can upsample.
            ("r.DefaultFeature.AntiAliasing".into(), "2".into()),
        ]
    }
}

/// A [CVars] value as the console takes it.
pub fn value_text(value: &toml::Value) -> String {
    match value {
        toml::Value::String(s) => s.clone(),
        toml::Value::Boolean(b) => if *b { "1" } else { "0" }.to_owned(),
        other => other.to_string(),
    }
}

impl Config {
    /// Returns the config and a problem to log, because the log isn't open yet this early.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(_) => {
                let _ = fs::write(path, DEFAULT_CONFIG);
                DEFAULT_CONFIG.to_owned()
            }
        };
        match toml::from_str(&text) {
            Ok(config) => (config, None),
            Err(e) => {
                let problem = format!("config error, using the defaults: {}", e.to_string().trim().replace('\n', " | "));
                (toml::from_str(DEFAULT_CONFIG).unwrap_or_default(), Some(problem))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_config_is_the_default() {
        let config: Config = toml::from_str(DEFAULT_CONFIG).expect("SolarOptimizer.toml parses");
        assert!(config.general.enabled && config.general.report && config.fixes.streaming_time_slicing);
        assert!(config.fixes.sdf_readback && config.fixes.debug_name_lookups && config.fixes.rhi_thread);
        assert!(config.fixes.memory_release && config.fixes.message_polling && config.fixes.cloth_cooking);
        assert!(config.fixes.file_reading && config.fixes.loading_wait);
        assert!(config.fixes.loading_budget && config.general.drop_log);
        assert_eq!(config.preset.limits(), Some(Vec::new()));
        assert!(!config.upscaler.enabled && config.cvars.is_empty());
        assert!(config.bench.stats_every_seconds == 0.0 && config.bench.cvars().is_empty());
        assert!(!config.profile.enabled && config.profile.samples_per_second == 500.0);
        assert!(config.console.commands.is_empty());
        assert!(config.upscaler.cvars().is_empty());
    }

    #[test]
    fn upscaler_values_are_clamped() {
        let up = Upscaler { enabled: true, screen_percentage: 10.0, sharpen: 9.0 };
        let cvars = up.cvars();
        assert_eq!(cvars[1], ("r.ScreenPercentage".to_string(), "50".to_string()));
        assert_eq!(cvars[2], ("r.Tonemapper.Sharpen".to_string(), "2".to_string()));
        assert_eq!(cvars[3], ("r.DefaultFeature.AntiAliasing".to_string(), "2".to_string()));
    }

    #[test]
    fn cvar_values_as_console_text() {
        let config: Config = toml::from_str("[CVars]\n\"r.A\" = 0\n\"r.B\" = 0.5\n\"r.C\" = true\n\"r.D\" = \"x\"\n").unwrap();
        let text: Vec<_> = config.cvars.values().map(value_text).collect();
        assert_eq!(text, ["0", "0.5", "1", "x"]);
    }

    #[test]
    fn old_config_is_reported_not_fatal() {
        let dir = std::env::temp_dir().join(format!("solaropt-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("SolarOptimizer.toml");
        fs::write(&path, "[Bench]\nSweepKey = \"F9\"\n").unwrap();
        let (config, problem) = Config::load(&path);
        assert!(problem.is_some_and(|p| p.contains("config error")) && config.general.enabled);
        let _ = fs::remove_dir_all(&dir);
    }
}
