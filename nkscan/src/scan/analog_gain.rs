//! Convert exposure multipliers to scanner units.

fn truncated_product(value: f64, gain: f64) -> f64 {
    let product = value * gain;
    let integer = product.trunc();
    if product != integer || product == 0.0 || !product.is_finite() {
        return integer;
    }

    // A product just below an integer can round up in f64 before the cast.
    // Only keep the rounded integer if x87's 64-bit mantissa rounds up too.
    if value.mul_add(gain, -product) < -half_x87_step_below(product) {
        integer - 1.0
    } else {
        integer
    }
}

pub(crate) fn exposure_word(exposure: u32, gain: f64) -> u32 {
    let product = truncated_product(f64::from(exposure), gain);
    // Nikon reads the low word of the truncated x87 integer. The
    // integer-indefinite result of a divide by zero has a zero low word.
    if product.is_finite() {
        product as u64 as u32
    } else {
        0
    }
}

fn half_x87_step_below(value: f64) -> f64 {
    let exponent_below = value.next_down().to_bits() >> 52;
    f64::from_bits((exponent_below - 64) << 52)
}
