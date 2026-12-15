//! Exact cross-document currency conversion and numeric cache comparisons.
/// Internal fixed-point scale (`10^4`) preserving 4 fractional digits before
/// exact half-away-from-zero conversion into integer cents (`i64`).
const FIXED_SCALE: i128 = 10_000;

/// Parses a decimal string (optional sign and `e`/`E` exponent) into exact
/// fixed-point `i128` scaled by `10^4` without `f64` rounding drift.
pub(super) fn parse_fixed_scaled(raw: &str) -> Option<i128> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let (mantissa, exp) = if let Some((m, e)) = rest.split_once(['e', 'E']) {
        (m, e.parse::<i32>().ok()?)
    } else {
        (rest, 0)
    };
    let (int_part, frac_part) =
        mantissa.split_once('.').unwrap_or((mantissa, ""));
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let digits = format!("{int_part}{frac_part}");
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        return Some(0);
    }
    let scale_digits = i32::try_from(FIXED_SCALE.ilog10()).ok()?;
    let shift = scale_digits
        .checked_add(exp)?
        .checked_sub(i32::try_from(frac_part.len()).ok()?)?;
    let val = trimmed.parse::<i128>().ok()?;
    let scaled = if shift >= 0 {
        val.checked_mul(10_i128.checked_pow(u32::try_from(shift).ok()?)?)?
    } else {
        let denom = 10_i128.checked_pow(shift.unsigned_abs())?;
        val.checked_add(denom / 2)? / denom
    };
    Some(if neg { scaled.checked_neg()? } else { scaled })
}

/// Converts a `10^4`-scaled value into exact integer cents (`i64`).
pub(super) fn fixed_to_cents_i64(scaled: i128) -> Option<i64> {
    let divisor = FIXED_SCALE / 100;
    let half = divisor / 2;
    let adjusted = if scaled >= 0 {
        scaled.checked_add(half)?
    } else {
        scaled.checked_sub(half)?
    };
    i64::try_from(adjusted / divisor).ok()
}

pub(super) fn formula_values_match(computed: f64, cached: f64) -> bool {
    if !computed.is_finite() || !cached.is_finite() {
        return false;
    }
    if computed == cached {
        return true;
    }
    // Tolerate binary noise, never a difference of one cent at large magnitudes.
    let scale = computed.abs().max(cached.abs());
    (computed - cached).abs() <= (8.0 * f64::EPSILON * scale).clamp(1e-9, 1e-4)
        && rounded_cents(computed) == rounded_cents(cached)
}

// Compare the decimal representation at the cent boundary without multiplying
// the binary float first (1.005 * 100 can round down to 100.499999...).
fn rounded_cents(value: f64) -> Option<f64> {
    Some(format!("{value}e2").parse::<f64>().ok()?.round())
}
