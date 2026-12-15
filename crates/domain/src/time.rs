use std::cmp::Ordering;

use crate::error::DomainError;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct StreamIndex(pub u32);

/// Presentation-order frame index into `MediaIndex::frames`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct FrameIndex(pub usize);

/// Index into `MediaIndex::keyframes`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct KeyframeIndex(pub usize);

/// Monotonic generation counter used to discard stale background worker results.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct JobGen(pub u64);

impl JobGen {
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

/// Strictly positive rational timebase (`num / den` seconds per tick).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Timebase {
    num: i32,
    den: i32,
}

impl Timebase {
    pub const fn new(num: i32, den: i32) -> Result<Self, DomainError> {
        if num <= 0 || den <= 0 {
            return Err(DomainError::InvalidTimebase { num, den });
        }
        Ok(Self { num, den })
    }

    #[must_use]
    pub const fn num(self) -> i32 {
        self.num
    }

    #[must_use]
    pub const fn den(self) -> i32 {
        self.den
    }

    #[must_use]
    pub fn as_f64(self) -> f64 {
        f64::from(self.num) / f64::from(self.den)
    }
}

/// Exact presentation timestamp in rational `Timebase` ticks.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Pts {
    pub ticks: i64,
    pub timebase: Timebase,
}

impl Pts {
    #[must_use]
    pub const fn new(ticks: i64, timebase: Timebase) -> Self {
        Self { ticks, timebase }
    }

    #[must_use]
    pub fn to_seconds(self) -> f64 {
        (self.ticks as f64) * self.timebase.as_f64()
    }

    /// Exact cross-timebase comparison with zero floating-point rounding error.
    #[must_use]
    pub fn cmp_exact(self, other: Self) -> Ordering {
        let lhs =
            i128::from(self.ticks) * i128::from(self.timebase.num) * i128::from(other.timebase.den);
        let rhs = i128::from(other.ticks)
            * i128::from(other.timebase.num)
            * i128::from(self.timebase.den);
        lhs.cmp(&rhs)
    }

    /// Rescales `self` into `target` timebase using exact 128-bit integer arithmetic
    /// with round-half-away-from-zero semantics (matching FFmpeg `AV_ROUND_NEAR_INF`).
    #[must_use]
    pub fn rescale_to(self, target: Timebase) -> Self {
        let num = i128::from(self.ticks) * i128::from(self.timebase.num) * i128::from(target.den);
        let den = i128::from(self.timebase.den) * i128::from(target.num);
        let rounded = div_round_half_away(num, den);
        let clamped = rounded.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
        Self {
            ticks: clamped,
            timebase: target,
        }
    }
}

pub(crate) const fn div_round_half_away(num: i128, den: i128) -> i128 {
    let half = den / 2;
    if num >= 0 {
        (num + half) / den
    } else {
        (num - half) / den
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_zero_or_negative_timebase() {
        assert!(Timebase::new(0, 90_000).is_err());
        assert!(Timebase::new(1, 0).is_err());
        assert!(Timebase::new(-1, 90_000).is_err());
        assert!(Timebase::new(1, -1000).is_err());
        assert!(Timebase::new(1, 90_000).is_ok());
    }

    #[test]
    fn compares_and_rescales_cross_timebases_without_float_drift() {
        let tb90k = Timebase::new(1, 90_000).unwrap();
        let tb48k = Timebase::new(1, 48_000).unwrap();
        let p1 = Pts::new(90_000, tb90k);
        let p2 = Pts::new(48_000, tb48k);
        assert_eq!(p1.cmp_exact(p2), Ordering::Equal);
        assert_eq!(p1.rescale_to(tb48k).ticks, 48_000);

        // 1001/30000 NTSC frame at frame 100_000: verify zero i64 overflow.
        let ntsc = Timebase::new(1001, 30_000).unwrap();
        let big = Pts::new(100_000, ntsc);
        let in_90k = big.rescale_to(tb90k);
        assert_eq!(in_90k.ticks, 300_300_000);
    }

    #[test]
    fn job_gen_increments_monotonically() {
        let g0 = JobGen::default();
        let g1 = g0.next();
        let g2 = g1.next();
        assert!(g0 < g1 && g1 < g2);
    }
}
