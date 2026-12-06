//! What the contacts page keeps out of the shell: which people the search
//! field shows.

/// Whether `contact` answers `query`: its name or any of its addresses
/// holds the words, ignoring case. An empty query answers everyone.
pub fn matches(name: &str, emails: &[String], query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    name.to_lowercase().contains(&query)
        || emails
            .iter()
            .any(|email| email.to_lowercase().contains(&query))
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn a_name_or_an_address_finds_a_person() {
        let emails = vec!["rui@work.example".to_string(), "r.costa@work.example".to_string()];
        assert!(matches("Rui Costa", &emails, ""));
        assert!(matches("Rui Costa", &emails, "rui"));
        assert!(matches("Rui Costa", &emails, "COSTA"));
        assert!(matches("Rui Costa", &emails, "r.costa@"));
        assert!(!matches("Rui Costa", &emails, "ines"));
        assert!(matches("Inês Duarte", &emails, "inês"));
    }
}
