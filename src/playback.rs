use std::time::Instant;

pub(crate) fn validate_speed(speed: f64) -> Result<(), String> {
    if !speed.is_finite() || !(speed as f32).is_finite() {
        return Err("speed must be a finite number within graphics precision".into());
    }
    Ok(())
}

pub(crate) struct PlaybackClock {
    anchor: Instant,
    time: f64,
    speed: f64,
}

impl PlaybackClock {
    pub fn new(now: Instant) -> Self {
        Self {
            anchor: now,
            time: 0.0,
            speed: 1.0,
        }
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn time(&self, now: Instant) -> f64 {
        self.time + now.duration_since(self.anchor).as_secs_f64() * self.speed
    }

    pub fn set_speed(&mut self, speed: f64, now: Instant) -> Result<(), String> {
        validate_speed(speed)?;
        self.time = self.time(now);
        self.anchor = now;
        self.speed = speed;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn speed_changes_are_continuous_and_support_pause_and_reverse() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut clock = PlaybackClock::new(start);
        assert_eq!(clock.time(at(2)), 2.0);
        clock.set_speed(0.5, at(2)).unwrap();
        assert_eq!(clock.time(at(2)), 2.0);
        assert_eq!(clock.time(at(6)), 4.0);
        clock.set_speed(0.0, at(6)).unwrap();
        assert_eq!(clock.time(at(20)), 4.0);
        clock.set_speed(-2.0, at(20)).unwrap();
        assert_eq!(clock.time(at(23)), -2.0);
        clock.set_speed(1.0, at(23)).unwrap();
        assert_eq!(clock.time(at(25)), 0.0);
    }

    #[test]
    fn invalid_speed_leaves_the_clock_unchanged() {
        let start = Instant::now();
        let mut clock = PlaybackClock::new(start);
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MAX] {
            assert!(clock.set_speed(value, start).is_err());
            assert_eq!(clock.speed(), 1.0);
        }
        assert_eq!(clock.time(start + Duration::from_secs(3)), 3.0);
    }
}
