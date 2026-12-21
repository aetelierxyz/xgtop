pub const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];

pub fn bytes(n: u64) -> String {
    let mut i = 0usize;
    let mut v = n;
    while v >= 1024 && i < UNITS.len() - 1 {
        v /= 1024;
        i += 1;
    }
    if i == 0 {
        return format!("{n} B");
    }
    let scale = 1u64 << (10 * i as u32);
    let whole = n / scale;
    let tenth = (n % scale) * 10 / scale;
    format!("{whole}.{tenth} {}", UNITS[i])
}

fn unit_for(n: u64) -> usize {
    let mut i = 0usize;
    let mut v = n;
    while v >= 1024 && i < UNITS.len() - 1 {
        v /= 1024;
        i += 1;
    }
    i
}

fn tenths(n: u64, i: usize) -> String {
    if i == 0 {
        return n.to_string();
    }
    let scale = 1u128 << (10 * i as u32);
    let t = (n as u128 * 10 + scale / 2) / scale;
    format!("{}.{}", t / 10, t % 10)
}

pub fn ratio_bytes(a: u64, b: u64) -> String {
    let i = unit_for(a.max(b));
    format!("{} / {} {}", tenths(a, i), tenths(b, i), UNITS[i])
}

pub fn short_bytes(n: u64) -> String {
    const K: u64 = 1024;
    const M: u64 = K * 1024;
    const G: u64 = M * 1024;
    if n >= G {
        if n < 10 * G {
            format!("{}.{}G", n / G, (n % G) * 10 / G)
        } else {
            format!("{}G", n / G)
        }
    } else if n >= M {
        format!("{}M", n / M)
    } else if n >= K {
        format!("{}K", n / K)
    } else {
        format!("{n}B")
    }
}

pub fn pct(num: u64, den: u64) -> u16 {
    if den == 0 {
        return 0;
    }
    let p = num.saturating_mul(100) / den;
    if p > 100 { 100 } else { p as u16 }
}

pub fn centi(v: u64) -> String {
    format!("{}.{:02}", v / 100, v % 100)
}

pub fn watts(mw: u32) -> u32 {
    (mw + 500) / 1000
}

pub fn opt<T: std::fmt::Display>(v: Option<T>) -> String {
    match v {
        Some(x) => x.to_string(),
        None => "--".into(),
    }
}

pub fn bar(percent: u16, width: usize) -> String {
    let p = if percent > 100 { 100 } else { percent } as usize;
    let filled = p * width / 100;
    let mut s = String::with_capacity(width * 3);
    for i in 0..width {
        s.push(if i < filled { '\u{2588}' } else { '\u{2591}' });
    }
    s
}

pub fn trunc(s: &str, width: usize) -> String {
    if s.chars().count() <= width {
        return s.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let mut out: String = s.chars().take(width.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}

pub fn age(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_scales_and_keeps_one_decimal() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(3_967_889_408), "3.6 GiB");
    }

    #[test]
    fn ratio_bytes_shares_the_unit_of_the_larger_value() {
        let gib = 1u64 << 30;
        assert_eq!(ratio_bytes(gib * 26 / 10, gib * 11), "2.6 / 11.0 GiB");
        assert_eq!(ratio_bytes(0, 0), "0 / 0 B");
        assert_eq!(ratio_bytes(512 << 20, 2 << 30), "0.5 / 2.0 GiB");
    }

    #[test]
    fn short_bytes_fits_five_columns() {
        assert_eq!(short_bytes(112 << 20), "112M");
        assert_eq!(short_bytes((24 << 30) / 10), "2.3G");
        assert_eq!(short_bytes(15 << 30), "15G");
        assert_eq!(short_bytes(1023), "1023B");
        for n in [0u64, 999, 1 << 20, 999 << 20, 9 << 30, 99 << 30] {
            assert!(short_bytes(n).len() <= 5, "{}", short_bytes(n));
        }
    }

    #[test]
    fn pct_clamps_and_guards_zero_denominator() {
        assert_eq!(pct(0, 0), 0);
        assert_eq!(pct(1, 2), 50);
        assert_eq!(pct(3, 2), 100);
    }

    #[test]
    fn watts_rounds_milliwatts() {
        assert_eq!(watts(136_499), 136);
        assert_eq!(watts(136_500), 137);
        assert_eq!(watts(0), 0);
    }

    #[test]
    fn bar_fills_proportionally_and_clamps() {
        assert_eq!(bar(50, 4).chars().filter(|c| *c == '\u{2588}').count(), 2);
        assert_eq!(bar(250, 4).chars().filter(|c| *c == '\u{2588}').count(), 4);
        assert_eq!(bar(37, 10).chars().count(), 10);
    }

    #[test]
    fn trunc_marks_cut_text() {
        assert_eq!(trunc("python", 10), "python");
        assert_eq!(trunc("python train.py", 8), "python \u{2026}");
        assert_eq!(trunc("abc", 0), "");
    }

    #[test]
    fn age_picks_one_unit() {
        assert_eq!(age(5), "5s");
        assert_eq!(age(125), "2m");
        assert_eq!(age(7300), "2h");
        assert_eq!(age(200_000), "2d");
    }
}
