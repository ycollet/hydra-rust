use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub workload: String,
    pub output: PathBuf,
    pub warmup_seconds: f64,
    pub seconds: f64,
    pub size: [u32; 2],
    pub javascript: bool,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, String> {
        let config: Self =
            serde_json::from_slice(&std::fs::read(path).map_err(|error| error.to_string())?)
                .map_err(|error| error.to_string())?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), String> {
        self.script()?;
        if !self.seconds.is_finite()
            || !(0.5..=60.0).contains(&self.seconds)
            || !self.warmup_seconds.is_finite()
            || !(0.0..=30.0).contains(&self.warmup_seconds)
        {
            return Err("Use 0.5-60 measurement seconds and 0-30 warmup seconds".into());
        }
        if !(64..=1920).contains(&self.size[0]) || !(64..=1080).contains(&self.size[1]) {
            return Err("Measurement dimensions must fit within 1920-by-1080 pixels".into());
        }
        if self.output.as_os_str().is_empty() || self.output.exists() {
            return Err("Choose a new, nonempty measurement output path".into());
        }
        if self.javascript && !cfg!(feature = "javascript") {
            return Err("JavaScript measurements require the javascript feature".into());
        }
        Ok(())
    }

    pub fn script(&self) -> Result<&'static str, String> {
        match self.workload.as_str() {
            "simple" => Ok(include_str!(
                "../../../.github/skills/compute-perf-index/scripts/simple.hydra"
            )),
            "medium" => Ok(include_str!(
                "../../../.github/skills/compute-perf-index/scripts/medium.hydra"
            )),
            "complex" => Ok(include_str!(
                "../../../.github/skills/compute-perf-index/scripts/complex.hydra"
            )),
            _ => Err("Unknown workload; use simple, medium, or complex".into()),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Statistics {
    pub frames: usize,
    pub mean_fps: f64,
    pub median_fps: f64,
    pub p05_fps: f64,
    pub p95_frame_ms: f64,
}

pub fn statistics(intervals: &[f64]) -> Option<Statistics> {
    if intervals.is_empty()
        || intervals
            .iter()
            .any(|value| !value.is_finite() || *value <= 0.0)
    {
        return None;
    }
    let mut sorted = intervals.to_vec();
    sorted.sort_by(f64::total_cmp);
    let percentile = |percent: usize| sorted[(sorted.len() * percent).div_ceil(100) - 1];
    let p95 = percentile(95);
    Some(Statistics {
        frames: intervals.len(),
        mean_fps: intervals.len() as f64 / intervals.iter().sum::<f64>(),
        median_fps: 1.0 / percentile(50),
        p05_fps: 1.0 / p95,
        p95_frame_ms: p95 * 1000.0,
    })
}

pub struct Recorder {
    pub config: Config,
    active: Option<Instant>,
    previous: Option<Instant>,
    start: Option<Instant>,
    start_unix: Option<f64>,
    end_unix: Option<f64>,
    intervals: Vec<f64>,
    complete: bool,
    reported: bool,
}

fn unix_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

impl Recorder {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            active: None,
            previous: None,
            start: None,
            start_unix: None,
            end_unix: None,
            intervals: Vec::with_capacity(4096),
            complete: false,
            reported: false,
        }
    }

    pub fn activate(&mut self) {
        self.active = Some(Instant::now());
    }

    pub fn observe(&mut self, now: Instant) {
        self.observe_at(now, unix_seconds());
    }

    fn observe_at(&mut self, now: Instant, unix: f64) {
        let Some(active) = self.active else { return };
        if self.complete
            || now.duration_since(active) < Duration::from_secs_f64(self.config.warmup_seconds)
        {
            return;
        }
        let Some(previous) = self.previous.replace(now) else {
            self.start = Some(now);
            self.start_unix = Some(unix);
            return;
        };
        let interval = now.duration_since(previous).as_secs_f64();
        if interval > 0.0 {
            self.intervals.push(interval);
        }
        if now.duration_since(self.start.unwrap()).as_secs_f64() >= self.config.seconds
            || self.intervals.len() >= 200_000
        {
            self.end_unix = Some(unix);
            self.complete = true;
        }
    }

    pub fn complete(&self) -> bool {
        self.complete
    }

    pub fn write(
        &mut self,
        mode: &str,
        graphics: serde_json::Value,
        error: Option<&str>,
    ) -> Result<(), String> {
        if self.reported {
            return Ok(());
        }
        let error = error.or_else(|| {
            (self.intervals.len() >= 200_000)
                .then_some("Measurement reached its frame-sample limit")
        });
        let report = serde_json::json!({
            "schema_version": 1,
            "features": {
                "gui": cfg!(feature = "gui"),
                "javascript": cfg!(feature = "javascript"),
                "audio": cfg!(feature = "audio"),
                "midi": cfg!(feature = "midi"),
                "osc": cfg!(feature = "osc"),
                "webcam": cfg!(feature = "webcam"),
                "screen": cfg!(feature = "screen"),
            },
            "mode": mode,
            "config": self.config,
            "statistics": statistics(&self.intervals),
            "frame_intervals_seconds": self.intervals,
            "measurement_start_unix": self.start_unix,
            "measurement_end_unix": self.end_unix,
            "graphics": graphics,
            "error": error,
        });
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.config.output)
            .map_err(|error| error.to_string())?;
        serde_json::to_writer_pretty(file, &report).map_err(|error| error.to_string())?;
        self.reported = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config {
            workload: "simple".into(),
            output: PathBuf::from("unused-perf-report.json"),
            warmup_seconds: 1.0,
            seconds: 0.5,
            size: [640, 360],
            javascript: false,
        }
    }

    #[test]
    fn statistics_use_total_time_and_nearest_rank_latency_percentiles() {
        let values = statistics(&[0.01, 0.02, 0.03, 0.04]).unwrap();
        assert!((values.mean_fps - 40.0).abs() < 1e-10);
        assert_eq!(values.median_fps, 50.0);
        assert_eq!(values.p05_fps, 25.0);
        assert_eq!(values.p95_frame_ms, 40.0);
        for invalid in [&[][..], &[0.0], &[f64::NAN]] {
            assert!(statistics(invalid).is_none());
        }
    }

    #[test]
    fn recording_excludes_warmup_and_stops_after_the_measured_window() {
        let mut recorder = Recorder::new(config());
        let start = Instant::now();
        recorder.observe_at(start, 100.0);
        assert!(recorder.start.is_none());
        recorder.active = Some(start);
        recorder.observe_at(start + Duration::from_millis(500), 100.5);
        assert!(recorder.start.is_none());
        recorder.observe_at(start + Duration::from_secs(1), 101.0);
        recorder.observe_at(start + Duration::from_millis(1250), 101.25);
        recorder.observe_at(start + Duration::from_millis(1500), 101.5);
        recorder.observe_at(start + Duration::from_secs(2), 102.0);
        assert!(recorder.complete());
        assert_eq!(recorder.intervals, [0.25, 0.25]);
        assert_eq!(recorder.start_unix, Some(101.0));
        assert_eq!(recorder.end_unix, Some(101.5));
    }

    #[test]
    fn configuration_rejects_unbounded_and_unknown_workloads() {
        let mut options = config();
        options.validate().unwrap();
        options.seconds = f64::INFINITY;
        assert!(options.validate().is_err());
        options.seconds = 1.0;
        options.size = [1920, 1920];
        assert!(options.validate().is_err());
        options.size = [640, 360];
        options.workload = "gallery".into();
        assert!(options.validate().is_err());
    }

    #[test]
    fn workloads_compile_without_devices_or_external_libraries() {
        for name in ["simple", "medium", "complex"] {
            let mut options = config();
            options.workload = name.into();
            let graph = hydra_rust::eval(options.script().unwrap()).unwrap();
            assert!(graph.shaders.iter().any(Option::is_some));
            #[cfg(feature = "javascript")]
            {
                let mut runtime =
                    hydra_rust::javascript::JavascriptRuntime::new(PathBuf::from(".")).unwrap();
                runtime.eval(options.script().unwrap()).unwrap();
            }
        }
    }
}
