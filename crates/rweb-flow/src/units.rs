//! The layout unit: an integer sixty-fourth of a logical pixel.
//!
//! Every length the core stores (block heights, line heights, glyph advances, scroll offsets)
//! is a whole number of [`Lu`], so sums never drift the way repeated float additions do: the
//! height of a document is exactly the sum of its blocks' heights, whatever order they were
//! measured in. Conversion to and from `f32` pixels happens only at the edges (a shaper's output,
//! the painter's input).

use core::fmt;
use core::iter::Sum;
use core::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

/// A length in sixty-fourths of a logical pixel.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Lu(pub i64);

impl Lu {
    /// Units per logical pixel.
    pub const PER_PX: i64 = 64;
    /// Zero.
    pub const ZERO: Lu = Lu(0);
    /// The largest length (used as "no limit").
    pub const MAX: Lu = Lu(i64::MAX / 4);

    /// `px` logical pixels, rounded to the nearest unit (non-finite values are zero).
    pub fn px(px: f32) -> Lu {
        if !px.is_finite() {
            return Lu::ZERO;
        }
        Lu((f64::from(px) * Self::PER_PX as f64).round() as i64)
    }

    /// A whole number of pixels.
    pub const fn whole_px(px: i64) -> Lu {
        Lu(px * Self::PER_PX)
    }

    /// In logical pixels.
    pub fn to_px(self) -> f32 {
        (self.0 as f64 / Self::PER_PX as f64) as f32
    }

    /// Whole pixels, rounded down.
    pub const fn floor_px(self) -> i64 {
        self.0.div_euclid(Self::PER_PX)
    }

    /// Rounded up to a whole number of pixels.
    #[must_use]
    pub const fn ceil_px(self) -> Lu {
        Lu((self.0 + Self::PER_PX - 1).div_euclid(Self::PER_PX) * Self::PER_PX)
    }

    /// The nearest whole number of pixels, the greater one of two that are as near.
    #[must_use]
    pub const fn round_px(self) -> Lu {
        Lu((self.0 + Self::PER_PX / 2).div_euclid(Self::PER_PX) * Self::PER_PX)
    }

    /// Whether it is a whole number of pixels.
    pub const fn is_whole_px(self) -> bool {
        self.0 % Self::PER_PX == 0
    }

    /// The larger of the two.
    #[must_use]
    pub fn max(self, other: Lu) -> Lu {
        Lu(self.0.max(other.0))
    }

    /// The smaller of the two.
    #[must_use]
    pub fn min(self, other: Lu) -> Lu {
        Lu(self.0.min(other.0))
    }

    /// Clamped to `lo..=hi` (`lo` wins when `lo > hi`).
    #[must_use]
    pub fn clamp(self, lo: Lu, hi: Lu) -> Lu {
        self.min(hi).max(lo)
    }

    /// `self * num / den`, rounded toward zero (`den` of zero gives zero).
    #[must_use]
    pub fn scale(self, num: i64, den: i64) -> Lu {
        if den == 0 {
            return Lu::ZERO;
        }
        Lu(((self.0 as i128 * num as i128) / den as i128) as i64)
    }
}

impl fmt::Debug for Lu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}lu({:.3}px)", self.0, self.to_px())
    }
}

impl Add for Lu {
    type Output = Lu;
    fn add(self, rhs: Lu) -> Lu {
        Lu(self.0 + rhs.0)
    }
}

impl Sub for Lu {
    type Output = Lu;
    fn sub(self, rhs: Lu) -> Lu {
        Lu(self.0 - rhs.0)
    }
}

impl AddAssign for Lu {
    fn add_assign(&mut self, rhs: Lu) {
        self.0 += rhs.0;
    }
}

impl SubAssign for Lu {
    fn sub_assign(&mut self, rhs: Lu) {
        self.0 -= rhs.0;
    }
}

impl Neg for Lu {
    type Output = Lu;
    fn neg(self) -> Lu {
        Lu(-self.0)
    }
}

impl Mul<i64> for Lu {
    type Output = Lu;
    fn mul(self, rhs: i64) -> Lu {
        Lu(self.0 * rhs)
    }
}

impl Div<i64> for Lu {
    type Output = Lu;
    fn div(self, rhs: i64) -> Lu {
        Lu(self.0 / rhs)
    }
}

impl Sum for Lu {
    fn sum<I: Iterator<Item = Lu>>(iter: I) -> Lu {
        Lu(iter.map(|l| l.0).sum())
    }
}

/// A rectangle in layout units: `x`, `y` of the top-left corner, then size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    /// Left.
    pub x: Lu,
    /// Top.
    pub y: Lu,
    /// Width.
    pub w: Lu,
    /// Height.
    pub h: Lu,
}

impl Rect {
    /// A rectangle.
    pub const fn new(x: Lu, y: Lu, w: Lu, h: Lu) -> Rect {
        Rect { x, y, w, h }
    }

    /// Moved by `dx`, `dy`.
    #[must_use]
    pub fn offset(self, dx: Lu, dy: Lu) -> Rect {
        Rect {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }

    /// Larger by `by` at each side.
    #[must_use]
    pub fn grown(self, by: Lu) -> Rect {
        Rect {
            x: self.x - by,
            y: self.y - by,
            w: self.w + by * 2,
            h: self.h + by * 2,
        }
    }

    /// What of it is in `other`: nothing high or nothing wide where that is none of it.
    #[must_use]
    pub fn within(self, other: Rect) -> Rect {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        Rect {
            x,
            y,
            w: (self.right().min(other.right()) - x).max(Lu::ZERO),
            h: (self.bottom().min(other.bottom()) - y).max(Lu::ZERO),
        }
    }

    /// Bottom edge.
    pub fn bottom(&self) -> Lu {
        self.y + self.h
    }

    /// Right edge.
    pub fn right(&self) -> Lu {
        self.x + self.w
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions_round_and_floor() {
        assert_eq!(Lu::px(1.0), Lu(64));
        assert_eq!(Lu::px(0.5), Lu(32));
        assert_eq!(Lu::px(f32::NAN), Lu::ZERO);
        assert_eq!(Lu(65).floor_px(), 1);
        assert_eq!(Lu(-1).floor_px(), -1);
        assert_eq!(Lu(64).ceil_px(), Lu(64));
        assert_eq!(Lu(65).ceil_px(), Lu(128));
        assert_eq!(Lu(0).ceil_px(), Lu(0));
        assert_eq!(Lu(-1).ceil_px(), Lu(0));
        assert_eq!(Lu(96).to_px(), 1.5);
        assert_eq!(Lu(100).scale(3, 2), Lu(150));
        assert_eq!(Lu(100).scale(3, 0), Lu::ZERO);
    }
}
