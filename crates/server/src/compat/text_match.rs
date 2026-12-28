//! "Contains" conditions that treat simplified, traditional and Japanese forms
//! of a character as equal. Text without such characters keeps plain `instr`.
use komga_core::han;
use sqlx::{QueryBuilder, Sqlite};

pub(crate) fn glob_literal(pattern: &mut String, ch: char) {
    match ch {
        '[' => pattern.push_str("[[]"),
        ']' => pattern.push_str("[]]"),
        '*' => pattern.push_str("[*]"),
        '?' => pattern.push_str("[?]"),
        _ => pattern.push(ch),
    }
}

/// Lets every Han character of a finished GLOB pattern match its other forms.
pub(crate) fn widen_glob(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    for ch in pattern.chars() {
        let forms = han::variants(ch);
        if forms.is_empty() {
            out.push(ch);
        } else {
            out.push('[');
            out.extend(forms);
            out.push(']');
        }
    }
    out
}

/// Matches `text` itself in a lowercased column, whatever the form of its characters.
pub(crate) fn exact_glob(text: &str) -> String {
    let mut pattern = String::with_capacity(text.len());
    for ch in text.to_ascii_lowercase().chars() {
        glob_literal(&mut pattern, ch);
    }
    widen_glob(&pattern)
}

/// `column` contains `text`, ignoring ASCII case and the form of Han characters.
pub(crate) fn push_contains(q: &mut QueryBuilder<'_, Sqlite>, column: &str, text: &str) {
    if han::has_variants(text) {
        q.push("lower(")
            .push(column)
            .push(") GLOB ")
            .push_bind(format!("*{}*", exact_glob(text)));
    } else {
        q.push("instr(lower(")
            .push(column)
            .push("),lower(")
            .push_bind(text.to_owned())
            .push("))>0");
    }
}

/// Puts rows whose whole title is `text` first; the caller adds the rest of the order.
pub(crate) fn push_exact_first(
    q: &mut QueryBuilder<'_, Sqlite>,
    title: &str,
    (entity, id): (&'static str, &'static str),
    text: &str,
) {
    let pattern = exact_glob(text.trim());
    q.push("(lower(")
        .push(title)
        .push(") GLOB ")
        .push_bind(pattern.clone())
        .push(" OR EXISTS(SELECT 1 FROM display_title t WHERE t.entity='")
        .push(entity)
        .push("' AND t.target_id=")
        .push(id)
        .push(" AND lower(t.title) GLOB ")
        .push_bind(pattern)
        .push(")) DESC,");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_stay_literal_and_forms_become_classes() {
        assert_eq!(exact_glob("A*[b]"), "a[*][[]b[]]");
        let pattern = exact_glob("战?");
        assert!(pattern.starts_with("[战") && pattern.ends_with("][?]"));
        assert!(pattern.contains('戰') && pattern.contains('戦'));
    }
}
