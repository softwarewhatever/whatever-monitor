//! Companies as people know them, and not as they are registered.

/// "Micro-Star International Co., Ltd." is "MSI", and "Realtek Semiconductor Co., Ltd." is "Realtek".
pub(crate) fn short_name(name: &str) -> String {
    const ABBREVIATED: [(&str, &str); 3] = [
        ("Micro-Star", "MSI"),
        ("ASUSTeK", "ASUS"),
        ("Hewlett-Packard", "HP"),
    ];
    const LEFT_OUT: [&str; 14] = [
        "co",
        "company",
        "computer",
        "corp",
        "corporation",
        "electronics",
        "gmbh",
        "inc",
        "international",
        "llc",
        "ltd",
        "semiconductor",
        "technologies",
        "technology",
    ];
    if let Some((_, short)) = ABBREVIATED.iter().find(|(long, _)| name.starts_with(long)) {
        return (*short).to_owned();
    }
    let mut words: Vec<&str> = name.split_whitespace().collect();
    let is_left_out = |word: &str| {
        let word = word.trim_matches([',', '.']).to_lowercase();
        LEFT_OUT.contains(&&*word)
    };
    while words.len() > 1 && words.last().is_some_and(|word| is_left_out(word)) {
        words.pop();
    }
    words.join(" ").trim_end_matches(',').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortens_the_names_of_companies() {
        for (long, short) in [
            ("Micro-Star International Co., Ltd.", "MSI"),
            ("ASUSTeK COMPUTER INC.", "ASUS"),
            (
                "American Megatrends International, LLC.",
                "American Megatrends",
            ),
            ("Realtek Semiconductor Co., Ltd.", "Realtek"),
            ("Dell Inc.", "Dell"),
            ("LENOVO", "LENOVO"),
            ("Technology", "Technology"),
        ] {
            assert_eq!(short_name(long), short);
        }
    }
}
