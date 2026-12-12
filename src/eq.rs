//! Parametric equalizer of a channel: seven bands. Each band has its own type,
//! frequency, level and width, and the whole equalizer has a drawable curve.
use serde::{Deserialize, Serialize};

use crate::engine::{Frame, RATE};

/// Number of bands in one equalizer.
pub const BANDS: usize = 7;
/// Range of the frequency of a band, in Hz.
pub const MIN_HZ: f32 = 20.0;
pub const MAX_HZ: f32 = 20_000.0;
/// How far a band can move the level, up or down, in dB.
pub const EQ_DB: f32 = 12.0;
/// Range of the width of a band. A high Q is a narrow band.
pub const MIN_Q: f32 = 0.3;
pub const MAX_Q: f32 = 8.0;

/// What a band does to the sound.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Kind {
    /// The band is bypassed.
    #[default]
    Off,
    /// Removes everything below the frequency.
    LowCut,
    /// Moves the level below the frequency.
    LowShelf,
    /// Moves the level around the frequency, and leaves the rest alone.
    Bell,
    /// Moves the level above the frequency.
    HighShelf,
    /// Removes everything above the frequency.
    HighCut,
}

impl Kind {
    pub const ALL: [Kind; 6] =
        [Kind::Off, Kind::LowCut, Kind::LowShelf, Kind::Bell, Kind::HighShelf, Kind::HighCut];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Off => "Off",
            Kind::LowCut => "Low cut",
            Kind::LowShelf => "Low shelf",
            Kind::Bell => "Bell",
            Kind::HighShelf => "High shelf",
            Kind::HighCut => "High cut",
        }
    }

    /// The cut filters remove sound, so they have no level to set.
    pub fn has_gain(self) -> bool {
        matches!(self, Kind::LowShelf | Kind::Bell | Kind::HighShelf)
    }

    /// The width shapes a cut or a bell. A shelf has a fixed slope.
    pub fn has_q(self) -> bool {
        matches!(self, Kind::LowCut | Kind::Bell | Kind::HighCut)
    }
}

/// One band of an equalizer.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Band {
    pub kind: Kind,
    /// Centre of a bell, corner of a shelf or of a cut.
    pub hz: f32,
    /// Level change in dB. A cut filter ignores it.
    pub db: f32,
    /// Width. A high value is narrow.
    pub q: f32,
}

impl Default for Band {
    fn default() -> Self {
        DEFAULT_BANDS[3]
    }
}

impl Band {
    /// True when the band does nothing: bypassed, or a shelf or bell at 0 dB.
    pub fn is_off(self) -> bool {
        self.kind == Kind::Off || (self.kind.has_gain() && self.db == 0.0)
    }

    /// The band with every value inside its range.
    fn clamped(self) -> Self {
        Self {
            kind: self.kind,
            hz: self.hz.clamp(MIN_HZ, MAX_HZ),
            db: self.db.clamp(-EQ_DB, EQ_DB),
            q: self.q.clamp(MIN_Q, MAX_Q),
        }
    }
}

/// The bands of a new equalizer: two shelves and three bells at useful places.
/// The two cuts are off, so a new channel is flat.
pub const DEFAULT_BANDS: [Band; BANDS] = [
    Band { kind: Kind::Off, hz: 80.0, db: 0.0, q: 0.707 },
    Band { kind: Kind::LowShelf, hz: 120.0, db: 0.0, q: 1.0 },
    Band { kind: Kind::Bell, hz: 500.0, db: 0.0, q: 0.9 },
    Band { kind: Kind::Bell, hz: 1_200.0, db: 0.0, q: 0.9 },
    Band { kind: Kind::Bell, hz: 3_500.0, db: 0.0, q: 0.9 },
    Band { kind: Kind::HighShelf, hz: 6_000.0, db: 0.0, q: 1.0 },
    Band { kind: Kind::Off, hz: 12_000.0, db: 0.0, q: 0.707 },
];

/// One biquad stage, in direct form I.
#[derive(Clone, Copy, Default)]
struct Biquad {
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Biquad {
    fn process(&mut self, c: Coeffs, x: f32) -> f32 {
        let y = c.b0 * x + c.b1 * self.x1 + c.b2 * self.x2 - c.a1 * self.y1 - c.a2 * self.y2;
        (self.x2, self.x1) = (self.x1, x);
        (self.y2, self.y1) = (self.y1, y);
        y
    }
}

/// Already divided by a0.
#[derive(Clone, Copy)]
struct Coeffs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Default for Coeffs {
    /// Passes the signal through unchanged.
    fn default() -> Self {
        Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 }
    }
}

impl Coeffs {
    /// Level at `hz`, as a linear factor. 1.0 means no change.
    fn magnitude(&self, hz: f32) -> f32 {
        let w = std::f32::consts::TAU * hz.clamp(MIN_HZ, MAX_HZ) / RATE as f32;
        let (sin, cos) = w.sin_cos();
        let (sin2, cos2) = (2.0 * w).sin_cos();
        let num = (self.b0 + self.b1 * cos + self.b2 * cos2, self.b1 * sin + self.b2 * sin2);
        let den = (1.0 + self.a1 * cos + self.a2 * cos2, self.a1 * sin + self.a2 * sin2);
        (num.0 * num.0 + num.1 * num.1).sqrt() / (den.0 * den.0 + den.1 * den.1).sqrt()
    }
}

/// (b0, b1, b2) and (a0, a1, a2), divided by a0.
fn normalize(b: [f32; 3], a: [f32; 3]) -> Coeffs {
    Coeffs { b0: b[0] / a[0], b1: b[1] / a[0], b2: b[2] / a[0], a1: a[1] / a[0], a2: a[2] / a[0] }
}

/// Low shelf, from the RBJ cookbook. `a` is the amplitude of the boost or cut.
fn low_shelf(db: f32, cos: f32, sin: f32) -> Coeffs {
    let a = 10f32.powf(db / 40.0);
    let alpha = sin / 2.0 * std::f32::consts::SQRT_2;
    let (up, down) = (a + 1.0, a - 1.0);
    let root = 2.0 * a.sqrt() * alpha;
    let b = [
        a * (up - down * cos + root),
        2.0 * a * (down - up * cos),
        a * (up - down * cos - root),
    ];
    let den = [up + down * cos + root, -2.0 * (down + up * cos), up + down * cos - root];
    normalize(b, den)
}

fn high_shelf(db: f32, cos: f32, sin: f32) -> Coeffs {
    let a = 10f32.powf(db / 40.0);
    let alpha = sin / 2.0 * std::f32::consts::SQRT_2;
    let (up, down) = (a + 1.0, a - 1.0);
    let root = 2.0 * a.sqrt() * alpha;
    let b = [
        a * (up + down * cos + root),
        -2.0 * a * (down + up * cos),
        a * (up + down * cos - root),
    ];
    let den = [up - down * cos + root, 2.0 * (down - up * cos), up - down * cos - root];
    normalize(b, den)
}

/// The filter of one band.
fn coeffs(band: Band) -> Coeffs {
    let (sin, cos) = (std::f32::consts::TAU * band.hz / RATE as f32).sin_cos();
    let q = band.q.clamp(MIN_Q, MAX_Q);
    let alpha = sin / (2.0 * q);
    match band.kind {
        Kind::Off => Coeffs::default(),
        Kind::LowCut => {
            let (b, a) = ((1.0 + cos) / 2.0, 1.0 + alpha);
            normalize([b, -2.0 * b, b], [a, -2.0 * cos, 1.0 - alpha])
        }
        Kind::HighCut => {
            let (b, a) = ((1.0 - cos) / 2.0, 1.0 + alpha);
            normalize([b, 2.0 * b, b], [a, -2.0 * cos, 1.0 - alpha])
        }
        Kind::Bell => {
            if band.db == 0.0 {
                return Coeffs::default();
            }
            let a = 10f32.powf(band.db / 40.0);
            normalize(
                [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
                [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
            )
        }
        Kind::LowShelf => low_shelf(band.db, cos, sin),
        Kind::HighShelf => high_shelf(band.db, cos, sin),
    }
}

/// Level change of `bands` at `hz`, in dB.
pub fn response_db(bands: &[Band; BANDS], hz: f32) -> f32 {
    bands
        .iter()
        .filter(|b| !b.is_off())
        .map(|b| 20.0 * coeffs(*b).magnitude(hz).log10())
        .sum()
}

/// One equalizer, with one filter state per ear.
#[derive(Clone, Copy)]
pub struct Equalizer {
    bands: [Band; BANDS],
    coeffs: [Coeffs; BANDS],
    /// Bands that change the sound. The others are skipped.
    active: [bool; BANDS],
    state: [[Biquad; BANDS]; 2],
}

impl Default for Equalizer {
    fn default() -> Self {
        let mut eq = Self {
            bands: DEFAULT_BANDS,
            coeffs: [Coeffs::default(); BANDS],
            active: [false; BANDS],
            state: [[Biquad::default(); BANDS]; 2],
        };
        eq.update();
        eq
    }
}

impl Equalizer {
    /// Sets the bands. Values outside their range are clamped.
    pub fn set(&mut self, bands: [Band; BANDS]) {
        let bands = bands.map(Band::clamped);
        if bands == self.bands {
            return;
        }
        self.bands = bands;
        self.update();
    }

    fn update(&mut self) {
        for band in 0..BANDS {
            self.coeffs[band] = coeffs(self.bands[band]);
            self.active[band] = !self.bands[band].is_off();
        }
    }

    /// True when the equalizer changes nothing.
    pub fn is_flat(&self) -> bool {
        !self.active.iter().any(|&on| on)
    }

    pub fn process(&mut self, frame: &mut Frame) {
        if self.is_flat() {
            return;
        }
        for (ear, sample) in frame.iter_mut().enumerate() {
            for band in 0..BANDS {
                if self.active[band] {
                    *sample = self.state[ear][band].process(self.coeffs[band], *sample);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn band(kind: Kind, hz: f32, db: f32) -> Band {
        Band { kind, hz, db, q: 0.9 }
    }

    fn bands_with(index: usize, band: Band) -> [Band; BANDS] {
        let mut bands = DEFAULT_BANDS;
        bands[index] = band;
        bands
    }

    /// Steady-state level of a sine of `hz` after `bands`. A sine has 0.707.
    fn level(bands: [Band; BANDS], hz: f32) -> f32 {
        let mut eq = Equalizer::default();
        eq.set(bands);
        let step = std::f32::consts::TAU * hz / RATE as f32;
        let n = RATE as usize / 4;
        let tail = n / 4;
        let mut sum = 0.0;
        for i in 0..n {
            let mut frame = [(i as f32 * step).sin(); 2];
            eq.process(&mut frame);
            if i >= n - tail {
                sum += frame[0] * frame[0];
            }
        }
        (sum / tail as f32).sqrt()
    }

    #[test]
    fn a_new_equalizer_is_flat_and_untouched() {
        let mut eq = Equalizer::default();
        assert!(eq.is_flat());
        for _ in 0..100 {
            let mut frame = [0.3; 2];
            eq.process(&mut frame);
            assert_eq!(frame, [0.3; 2]);
        }
        assert_eq!(response_db(&DEFAULT_BANDS, 1_000.0), 0.0);
    }

    #[test]
    fn a_bell_moves_only_its_band() {
        let bands = bands_with(3, band(Kind::Bell, 1_200.0, EQ_DB));
        assert!(level(bands, 1_200.0) > 2.0, "the bell must lift its centre");
        assert!((level(bands, 60.0) - 0.707).abs() < 0.05, "the bell must leave 60 Hz alone");
        assert!((response_db(&bands, 1_200.0) - EQ_DB).abs() < 0.5);
    }

    #[test]
    fn the_shelves_move_the_ends() {
        let low = bands_with(1, band(Kind::LowShelf, 120.0, EQ_DB));
        assert!(level(low, 30.0) > 1.5);
        assert!((level(low, 8_000.0) - 0.707).abs() < 0.05);

        let high = bands_with(5, band(Kind::HighShelf, 6_000.0, EQ_DB));
        assert!(level(high, 12_000.0) > 1.5);
        assert!((level(high, 60.0) - 0.707).abs() < 0.05);
    }

    #[test]
    fn the_cuts_remove_their_side() {
        let low_cut = bands_with(0, band(Kind::LowCut, 100.0, 0.0));
        assert!(level(low_cut, 30.0) < 0.2, "a low cut at 100 Hz must silence 30 Hz");
        assert!((level(low_cut, 5_000.0) - 0.707).abs() < 0.05);

        let high_cut = bands_with(6, band(Kind::HighCut, 8_000.0, 0.0));
        assert!(level(high_cut, 15_000.0) < 0.2);
        assert!((level(high_cut, 100.0) - 0.707).abs() < 0.05);
    }

    #[test]
    fn extreme_settings_stay_stable() {
        let mut bands = DEFAULT_BANDS;
        for b in bands.iter_mut() {
            b.kind = Kind::Bell;
            b.db = 99.0;
            b.hz = 0.0;
            b.q = 0.0;
        }
        let mut eq = Equalizer::default();
        eq.set(bands);
        for i in 0..4_800 {
            let mut frame = [(i as f32 * 0.01).sin(); 2];
            eq.process(&mut frame);
            assert!(frame[0].is_finite() && frame[1].is_finite());
        }
    }

    #[test]
    fn a_short_width_is_narrow() {
        let wide = bands_with(3, Band { kind: Kind::Bell, hz: 1_000.0, db: EQ_DB, q: MIN_Q });
        let narrow = bands_with(3, Band { kind: Kind::Bell, hz: 1_000.0, db: EQ_DB, q: MAX_Q });
        // far from the centre a narrow band changes much less
        assert!(response_db(&narrow, 200.0) < response_db(&wide, 200.0));
    }
}
