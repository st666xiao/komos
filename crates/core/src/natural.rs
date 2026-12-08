//! The filename order used for Komga's archive pages and book numbering.

use std::cmp::Ordering;
use std::iter::Peekable;

use unicode_normalization::UnicodeNormalization;

/// Compare names by case-insensitive UTF-16 text and ASCII decimal runs.
///
/// Leading zeroes have no weight. Callers that need to retain central-directory
/// order for equal page names must use a stable sort.
pub fn compare(left: &str, right: &str) -> Ordering {
    let mut left = left.encode_utf16().peekable();
    let mut right = right.encode_utf16().peekable();

    loop {
        let order = match (left.peek().copied(), right.peek().copied()) {
            (Some(a), Some(b)) => match (digit(a), digit(b)) {
                (Some(_), Some(_)) => number(&mut left).cmp(&number(&mut right)),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => {
                    left.next();
                    right.next();
                    lowercase(a).cmp(&lowercase(b))
                }
            },
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => return Ordering::Equal,
        };

        if order != Ordering::Equal {
            return order;
        }
    }
}

fn digit(unit: u16) -> Option<u64> {
    (u16::from(b'0')..=u16::from(b'9'))
        .contains(&unit)
        .then(|| u64::from(unit - u16::from(b'0')))
}

fn number(units: &mut Peekable<impl Iterator<Item = u16>>) -> u64 {
    let mut number = 0_u64;
    while let Some(value) = units.peek().copied().and_then(digit) {
        number = number.wrapping_mul(10).wrapping_add(value);
        units.next();
    }
    number
}

fn lowercase(unit: u16) -> u16 {
    char::from_u32(u32::from(unit))
        .and_then(|value| value.to_lowercase().next())
        .and_then(|value| u16::try_from(u32::from(value)).ok())
        .unwrap_or(unit)
}

/// Prepare a book's filename stem for ordering. Page paths compare as stored.
pub fn normalize_book_name(name: &str) -> String {
    let normalized = name
        .trim_matches(|ch: char| {
            (ch.is_whitespace() && ch != '\u{0085}') || ('\u{001c}'..='\u{001f}').contains(&ch)
        })
        .nfkd()
        .filter(|ch| !('\u{0300}'..='\u{036f}').contains(ch))
        .map(|ch| match ch {
            'Ł' => 'L',
            'ł' => 'l',
            'Đ' => 'D',
            'đ' => 'd',
            'Ɨ' | 'ᵻ' | 'ᶧ' => 'I',
            'ɨ' | 'ᶤ' => 'i',
            'Ʉ' | 'ᵾ' => 'U',
            'ʉ' | 'ᶶ' => 'u',
            'Ŧ' => 'T',
            'ŧ' => 't',
            _ => ch,
        });

    let mut result = String::with_capacity(name.len());
    let mut in_whitespace = false;
    for ch in normalized {
        // Komga's Java regex uses ASCII whitespace; include its vertical tab.
        let whitespace = ch.is_ascii_whitespace() || ch == '\u{b}';
        if !whitespace {
            result.push(ch);
        } else if !in_whitespace {
            result.push(' ');
        }
        in_whitespace = whitespace;
    }
    result
}

/// Normalize text with Unicode NFKC.
pub fn nfkc(text: &str) -> String {
    text.nfkc().collect()
}
