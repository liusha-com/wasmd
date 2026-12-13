//! Optional OS-level limits for one guest process. These are independent of
//! Wasm instruction budgets and per-linear-memory limits.
use crate::CliError;

#[cfg(target_os = "linux")]
#[path = "limits/linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "limits/windows.rs"]
mod platform;

#[derive(Default)]
pub(crate) struct Limits {
    pub(crate) cpu_millis: Option<u32>,
    pub(crate) memory_bytes: Option<u64>,
}

impl Limits {
    pub(crate) fn apply(&self) -> Result<(), CliError> {
        if self.cpu_millis.is_none() && self.memory_bytes.is_none() {
            return Ok(());
        }
        #[cfg(any(target_os = "linux", windows))]
        return platform::apply(self);
        #[cfg(not(any(target_os = "linux", windows)))]
        Err(CliError::input(
            "service CPU and memory limits require Linux or Windows",
        ))
    }
}

// Parse as a fixed-point decimal. Converting a floating-point number to an
// integer quota can silently round down even for an exact number of millicores.
pub(crate) fn parse_cpus(value: &str) -> Result<u32, CliError> {
    let invalid =
        || CliError::usage("cpus (--cpus) requires a positive CPU count in increments of 0.001");
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    let fraction = fraction.trim_end_matches('0');
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || fraction.len() > 3
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid());
    }
    let mut millis = whole.parse::<u32>().map_err(|_| invalid())?;
    for digit in fraction.bytes().chain(std::iter::repeat(b'0')).take(3) {
        millis = millis
            .checked_mul(10)
            .and_then(|n| n.checked_add(u32::from(digit - b'0')))
            .ok_or_else(invalid)?;
    }
    if millis == 0 {
        return Err(invalid());
    }
    Ok(millis)
}

pub(crate) fn parse_memory(value: &str) -> Result<u64, CliError> {
    let invalid = || {
        CliError::usage(
            "mem_limit (--memory) requires positive bytes or an integer size such as 512m or 1GiB",
        )
    };
    let (amount, unit) = value.split_at(value.bytes().take_while(u8::is_ascii_digit).count());
    let multiplier = match unit.to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        "t" | "tb" | "tib" => 1 << 40,
        _ => return Err(invalid()),
    };
    amount
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(multiplier))
        .filter(|n| *n > 0 && i64::try_from(*n).is_ok())
        .ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_counts_use_exact_thousandths() {
        for (text, expected) in [("2", 2000), ("1.50", 1500), ("0.125", 125), ("0.0010", 1)] {
            assert_eq!(parse_cpus(text).unwrap(), expected);
        }
        for bad in ["", "0", "-1", "NaN", "inf", "0.0001", "0.1.2", "4294968"] {
            assert!(parse_cpus(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn memory_units_are_binary_and_checked() {
        for (text, expected) in [
            ("4096", 4096),
            ("64k", 65536),
            ("512M", 512 << 20),
            ("2GiB", 2 << 30),
        ] {
            assert_eq!(parse_memory(text).unwrap(), expected);
        }
        for bad in ["", "-1", "0m", "1.5m", "3x", "GB", "18446744073709551615g"] {
            assert!(parse_memory(bad).is_err(), "{bad}");
        }
    }
}
