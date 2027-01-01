//! An exact amount, as one whole number over another.
//!
//! It is never brought to its lowest terms: that takes far longer than the
//! calculation itself once a power made the numbers long.

use num_bigint::BigInt;
use num_traits::{One, Signed, ToPrimitive, Zero};

/// Bits of the two numbers of an amount together, at most. Compound interest
/// of 360 months with a rate of six decimals takes some 14,400.
const MAX_BITS: u64 = 65_536;
const MAX_EXPONENT: u32 = 1000;

#[derive(Clone, Debug)]
pub struct Fraction {
    numerator: BigInt,
    /// Above zero.
    denominator: BigInt,
}

impl Fraction {
    /// `denominator` is above zero.
    pub fn new(numerator: BigInt, denominator: BigInt) -> Self {
        Self {
            numerator,
            denominator,
        }
    }

    pub fn is_zero(&self) -> bool {
        self.numerator.is_zero()
    }

    /// The whole number it is, if it is one.
    pub fn whole(&self) -> Option<BigInt> {
        (&self.numerator % &self.denominator)
            .is_zero()
            .then(|| &self.numerator / &self.denominator)
    }

    /// How many bits longer the first number is: a result of 300 digits has
    /// some 1000, and one with 300 zeros after the point some -1000.
    pub fn size(&self) -> i64 {
        self.numerator.bits() as i64 - self.denominator.bits() as i64
    }

    pub fn negative(self) -> Self {
        Self::new(-self.numerator, self.denominator)
    }

    pub fn plus(self, other: &Self) -> Option<Self> {
        // Sums of cents stay as short as they are.
        if self.denominator == other.denominator {
            return Self::new(self.numerator + &other.numerator, self.denominator).bounded();
        }
        let left = self.numerator * &other.denominator;
        let right = &other.numerator * &self.denominator;
        Self::new(left + right, self.denominator * &other.denominator).bounded()
    }

    pub fn times(self, other: &Self) -> Option<Self> {
        Self::new(
            self.numerator * &other.numerator,
            self.denominator * &other.denominator,
        )
        .bounded()
    }

    pub fn over(self, other: &Self) -> Option<Self> {
        if other.is_zero() {
            return None;
        }
        let turned = Self::new(
            &other.denominator * other.numerator.signum(),
            other.numerator.abs(),
        );
        self.times(&turned)
    }

    /// Only whole exponents: any other gives a number without an end.
    pub fn power(self, exponent: &Self) -> Option<Self> {
        let exponent = exponent.whole()?;
        let times = exponent.abs().to_u32().filter(|by| *by <= MAX_EXPONENT)?;
        // Known before it is calculated.
        if self.bits() * u64::from(times) > MAX_BITS {
            return None;
        }
        let raised = Self::new(self.numerator.pow(times), self.denominator.pow(times));
        if exponent.is_negative() {
            Self::new(BigInt::one(), BigInt::one()).over(&raised)
        } else {
            Some(raised)
        }
    }

    /// Times 10 as often as `places`, and rounded, halves away from zero.
    pub fn rounded(&self, places: u32) -> BigInt {
        let scaled = self.numerator.abs() * BigInt::from(10).pow(places);
        let twice = &self.denominator * 2;
        let rounded = (scaled * 2 + &self.denominator) / twice;
        rounded * self.numerator.signum()
    }

    /// The zeros after the point of an amount below 1 that is not zero: 2 in
    /// 0.0033.
    pub fn zeros(&self) -> u32 {
        // By its bits there are so many at least, and hardly more.
        let mut zeros = (-self.size() - 1).max(0) as u32 * 301 / 1000;
        let mut scaled = self.numerator.abs() * BigInt::from(10).pow(zeros + 1);
        while scaled < self.denominator {
            zeros += 1;
            scaled *= 10;
        }
        zeros
    }

    fn bits(&self) -> u64 {
        self.numerator.bits() + self.denominator.bits()
    }

    fn bounded(self) -> Option<Self> {
        (self.bits() <= MAX_BITS).then_some(self)
    }
}
