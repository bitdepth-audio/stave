//! A finite Hertz-contact force pulse for exciting a resonator.

/// A preallocated Hertz contact pulse. `strike` sets its duration and
/// impulse; `tick` emits the Hertz-like normalized `sin³` force profile.
/// The pulse is finite and does no allocation while processing audio.
#[derive(Clone, Debug, Default)]
pub struct Mallet {
    remaining: u32,
    length: u32,
    at: u32,
    impulse: f32,
    sample_rate: f32,
}

impl Mallet {
    /// Create a pulse generator for a sample rate.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            ..Self::default()
        }
    }

    /// Start a strike. Hardness is in `[0, 1]`, velocity in `(0, 1]`.
    /// Soft contact lasts 6 ms and hard contact 0.15 ms; duration follows
    /// the Hertz impact relation `v^(-1/5)`. The supplied velocity is also
    /// the force impulse. Latency is zero; the pulse tail is its contact time.
    pub fn strike(&mut self, hardness: f32, velocity: f32) {
        let h = hardness.clamp(0.0, 1.0);
        let v = velocity.clamp(f32::MIN_POSITIVE, 1.0);
        let tau = (0.006 * (1.0 - h) + 0.00015 * h) * v.powf(-0.2);
        self.length = (tau * self.sample_rate).ceil().max(1.0) as u32;
        self.remaining = self.length;
        self.at = 0;
        self.impulse = v;
    }

    /// Process one force sample. Returns zero after contact ends.
    #[inline]
    pub fn tick(&mut self) -> f32 {
        if self.remaining == 0 {
            return 0.0;
        }
        let phase = (self.at as f32 + 0.5) / self.length as f32;
        let sine = (core::f32::consts::PI * phase).sin();
        let value = self.impulse
            * 3.0
            * core::f32::consts::PI
            * 0.25
            * sine
            * sine
            * sine
            * self.sample_rate
            / self.length as f32;
        self.at += 1;
        self.remaining -= 1;
        value
    }

    /// Whether the contact pulse has finished.
    pub fn is_finished(&self) -> bool {
        self.remaining == 0
    }
}

#[cfg(test)]
mod tests {
    use super::Mallet;

    #[test]
    fn harder_contact_is_shorter_and_impulse_is_normalized() {
        let mut soft = Mallet::new(48_000.0);
        let mut hard = Mallet::new(48_000.0);
        soft.strike(0.0, 1.0);
        hard.strike(1.0, 1.0);
        let mut soft_sum = 0.0;
        let mut hard_sum = 0.0;
        let (mut ns, mut nh) = (0, 0);
        while !soft.is_finished() {
            soft_sum += soft.tick() / 48_000.0;
            ns += 1;
        }
        while !hard.is_finished() {
            hard_sum += hard.tick() / 48_000.0;
            nh += 1;
        }
        assert!(nh < ns);
        assert!((soft_sum - 1.0).abs() < 0.002);
        assert!((hard_sum - 1.0).abs() < 0.02);
    }
}
