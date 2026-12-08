use komga_core::natural::{compare, normalize_book_name};
use std::cmp::Ordering;

#[test]
fn komga_natural_order_is_stable_for_equivalent_digit_runs() {
    let mut names = [
        "p10.png", "p2.png", "p002.png", "p9.png", "p２.png", "p!.png",
    ];
    names.sort_by(|a, b| compare(a, b));
    assert_eq!(
        names,
        [
            "p2.png", "p002.png", "p9.png", "p10.png", "p!.png", "p２.png"
        ]
    );
    assert_eq!(compare("P002.PNG", "p2.png"), Ordering::Equal);
    assert_eq!(compare("p18446744073709551616", "p0"), Ordering::Equal);
    assert_eq!(compare("p2a", "p002z"), Ordering::Less);
    assert_eq!(compare("p", "p0"), Ordering::Less);
    // Java compares UTF-16 code units, placing supplementary characters below U+FF00.
    assert_eq!(compare("𐐀", "Ａ"), Ordering::Less);
    assert_eq!(compare("É", "é"), Ordering::Equal);
}

#[test]
fn normalizes_books_for_comparison_without_changing_page_names() {
    assert_eq!(normalize_book_name("  Élan\t  Łódź ２  "), "Elan Lodz 2");
    assert_ne!(compare("p2.png", "p２.png"), Ordering::Equal);
}
