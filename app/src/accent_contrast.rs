//! WCAG contrast, for the render tests that check dimmed text over
//! every surface it can land on.

pub(crate) fn channels(hex: &str) -> [f64; 3] {
    let hex = hex.trim_start_matches('#');
    let byte = |at: usize| f64::from(u8::from_str_radix(&hex[at..at + 2], 16).expect("hex digits"));
    [byte(0), byte(2), byte(4)]
}

fn luminance(hex: &str) -> f64 {
    let [r, g, b] = channels(hex).map(|c| {
        let c = c / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub(crate) fn contrast(a: &str, b: &str) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
