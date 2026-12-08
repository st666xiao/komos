//! A bounded subset of the Komga/Lucene query parser. User text remains bound
//! data, including literal FTS/SQL punctuation.
use super::catalog::Kind;
use crate::error::ApiError;
use sqlx::{QueryBuilder, Sqlite};

#[derive(Debug, PartialEq)]
enum Token {
    Word(String, Option<String>),
    Phrase(String),
    Left,
    Right,
    Colon,
    And,
    Or,
    Not,
    Plus,
}

fn glob_literal(pattern: &mut String, ch: char) {
    match ch {
        '[' => pattern.push_str("[[]"),
        ']' => pattern.push_str("[]]"),
        '*' => pattern.push_str("[*]"),
        '?' => pattern.push_str("[?]"),
        _ => pattern.push(ch),
    }
}

fn tokenize(input: &str) -> Option<Vec<Token>> {
    if input.len() > 4096 {
        return None;
    }
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(first) = chars.next() {
        if first.is_whitespace() {
            continue;
        }
        if tokens.len() == 128 {
            return None;
        }
        tokens.push(match first {
            '(' => Token::Left,
            ')' => Token::Right,
            ':' => Token::Colon,
            '+' => Token::Plus,
            '-' | '!' => Token::Not,
            '"' => {
                let mut text = String::new();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => text.push(chars.next()?),
                        ch => text.push(ch),
                    }
                }
                Token::Phrase(text)
            }
            _ => {
                let mut text = String::new();
                let mut pattern = String::new();
                let mut wildcard = false;
                let mut escaped = false;
                let mut ch = first;
                loop {
                    match ch {
                        '\\' => {
                            let literal = chars.next()?;
                            escaped = true;
                            text.push(literal);
                            glob_literal(&mut pattern, literal);
                        }
                        '*' | '?' => {
                            wildcard = true;
                            text.push(ch);
                            pattern.push(ch);
                        }
                        '[' | ']' | '{' | '}' | '^' | '~' | '/' => return None,
                        _ => {
                            text.push(ch);
                            pattern.push(ch);
                        }
                    }
                    if !chars
                        .peek()
                        .is_some_and(|c| !c.is_whitespace() && !matches!(c, '(' | ')' | ':' | '"'))
                    {
                        break;
                    }
                    ch = chars.next()?;
                }
                match text.as_str() {
                    "AND" | "&&" if !escaped => Token::And,
                    "OR" | "||" if !escaped => Token::Or,
                    "NOT" if !escaped => Token::Not,
                    _ => Token::Word(text, wildcard.then_some(pattern)),
                }
            }
        });
    }
    Some(tokens)
}

enum Expr {
    All,
    Term {
        field: Option<String>,
        text: String,
        glob: Option<String>,
    },
    Group(Vec<(Occurrence, Expr)>),
}

impl Expr {
    fn uses_sharing_label(&self) -> bool {
        match self {
            Self::Term { field, .. } => field.as_deref() == Some("sharing_label"),
            Self::Group(clauses) => clauses.iter().any(|(_, expr)| expr.uses_sharing_label()),
            Self::All => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Occurrence {
    Required,
    Optional,
    Prohibited,
}

struct Parser(std::iter::Peekable<std::vec::IntoIter<Token>>);

impl Parser {
    fn group(&mut self, depth: usize, field: Option<&str>) -> Option<Expr> {
        if depth > 12 {
            return None;
        }
        let mut clauses: Vec<(Occurrence, Expr)> = Vec::new();
        while self.0.peek().is_some_and(|t| t != &Token::Right) {
            let conjunction = match self.0.peek() {
                Some(Token::And | Token::Or) if !clauses.is_empty() => self.0.next(),
                _ => None,
            };
            if conjunction == Some(Token::Or)
                && let Some((occur, _)) = clauses.last_mut()
                && *occur != Occurrence::Prohibited
            {
                *occur = Occurrence::Optional;
            }
            let occur = match self.0.peek() {
                Some(Token::Plus | Token::Not) => {
                    if self.0.next() == Some(Token::Not) {
                        Occurrence::Prohibited
                    } else {
                        Occurrence::Required
                    }
                }
                _ if conjunction == Some(Token::Or) => Occurrence::Optional,
                _ => Occurrence::Required,
            };
            let first = self.0.next()?;
            let (token, field) = match (first, self.0.peek()) {
                (Token::Word(name, _), Some(Token::Colon)) => {
                    self.0.next();
                    (self.0.next()?, Some(name))
                }
                (token, _) => (token, field.map(str::to_owned)),
            };
            let expr = match token {
                Token::Word(text, _) if field.as_deref() == Some("*") && text == "*" => Expr::All,
                Token::Word(text, glob) => Expr::Term { field, text, glob },
                Token::Phrase(text) => Expr::Term {
                    field,
                    text,
                    glob: None,
                },
                Token::Left => {
                    let group = self.group(depth + 1, field.as_deref())?;
                    if self.0.next()? != Token::Right {
                        return None;
                    }
                    group
                }
                _ => return None,
            };
            clauses.push((occur, expr));
        }
        if clauses.is_empty() {
            return None;
        }
        if depth == 0 {
            // The pinned Komga version appends *:* with default AND, making
            // top-level optional clauses affect ranking only.
            clauses.push((Occurrence::Required, Expr::All));
        }
        Some(Expr::Group(clauses))
    }
}

pub(crate) fn apply(
    q: &mut QueryBuilder<'_, Sqlite>,
    kind: Kind,
    input: &str,
    room_admin: Option<bool>,
) -> Result<(), ApiError> {
    if input.trim().is_empty() {
        return Ok(());
    }
    let query = tokenize(input).and_then(|tokens| {
        let mut parser = Parser(tokens.into_iter().peekable());
        parser.group(0, None).filter(|_| parser.0.next().is_none())
    });
    q.push(" AND ");
    if let Some(query) = query {
        if room_admin == Some(false) && query.uses_sharing_label() {
            return Err(super::forbidden());
        }
        predicate(q, kind, &query, room_admin.is_some());
    } else {
        q.push("0");
    }
    Ok(())
}

fn predicate(q: &mut QueryBuilder<'_, Sqlite>, kind: Kind, expr: &Expr, room: bool) {
    match expr {
        Expr::All => {
            q.push("1");
        }
        Expr::Term { field, text, glob } => {
            term(q, kind, field.as_deref(), text, glob.as_deref(), room)
        }
        Expr::Group(clauses) => {
            let required = clauses.iter().any(|(o, _)| *o == Occurrence::Required);
            q.push("(");
            if required {
                q.push("1");
            } else {
                q.push("(0");
                for (occur, expr) in clauses {
                    if *occur == Occurrence::Optional {
                        q.push(" OR ");
                        predicate(q, kind, expr, room);
                    }
                }
                q.push(")");
            }
            for (occur, expr) in clauses {
                match occur {
                    Occurrence::Optional => continue,
                    Occurrence::Prohibited => {
                        q.push(" AND NOT ");
                    }
                    Occurrence::Required => {
                        q.push(" AND ");
                    }
                }
                predicate(q, kind, expr, room);
            }
            q.push(")");
        }
    }
}

type Target = (&'static str, Option<&'static str>);
const ROOM_BOOK_TAG: Target = (
    "t.tag",
    Some(
        "book_tag t JOIN book x ON x.id=t.book_id
          WHERE x.series_id=s.id AND x.id NOT IN (SELECT id FROM rr_excluded_books)",
    ),
);
const ROOM_BOOK_AUTHOR: Target = (
    "a.name",
    Some(
        "book_author a JOIN book x ON x.id=a.book_id
          WHERE x.series_id=s.id AND x.id NOT IN (SELECT id FROM rr_excluded_books)",
    ),
);

fn term(
    q: &mut QueryBuilder<'_, Sqlite>,
    kind: Kind,
    field: Option<&str>,
    text: &str,
    glob: Option<&str>,
    room: bool,
) {
    // The old web search stored languages as namespaced book tags.
    let book_language =
        kind == Kind::Book && field.is_some_and(|name| name.eq_ignore_ascii_case("language"));
    let field = if book_language { Some("tag") } else { field };
    let targets: &[Target] = match (kind, field) {
        (Kind::Book, None) => &[("coalesce(bm.title,b.name)", None), ("bm.isbn", None)],
        (Kind::Book, Some("title")) => &[("coalesce(bm.title,b.name)", None)],
        (Kind::Book, Some("isbn")) => &[("bm.isbn", None)],
        (Kind::Book, Some("status")) => &[("m.status", None)],
        (Kind::Book, Some("tag")) => &[("t.tag", Some("book_tag t WHERE t.book_id=b.id"))],
        (Kind::Book, Some("author")) => &[("a.name", Some("book_author a WHERE a.book_id=b.id"))],
        (Kind::Series, None | Some("title")) => &[
            ("coalesce(sm.title,s.name)", None),
            ("sm.title_sort", None),
            (
                "a.title",
                Some("series_alternate_title a WHERE a.series_id=s.id"),
            ),
        ],
        (Kind::Series, Some("publisher")) => &[("sm.publisher", None)],
        (Kind::Series, Some("status")) => &[("sm.status", None)],
        (Kind::Series, Some("language")) => &[("sm.language", None)],
        (Kind::Series, Some("genre")) => {
            &[("g.genre", Some("series_genre g WHERE g.series_id=s.id"))]
        }
        (Kind::Series, Some("sharing_label")) => &[(
            "l.label",
            Some("series_sharing_label l WHERE l.series_id=s.id"),
        )],
        (Kind::Series, Some("author")) if room => &[
            ROOM_BOOK_AUTHOR,
            (
                "a.value ->> '$.name'",
                Some("json_each(agg.authors_json) a WHERE 1=1"),
            ),
        ],
        (Kind::Series, Some("author")) => &[(
            "a.value ->> '$.name'",
            Some("json_each(agg.authors_json) a WHERE 1=1"),
        )],
        (Kind::Series, Some("series_tag")) => {
            &[("t.tag", Some("series_tag t WHERE t.series_id=s.id"))]
        }
        (Kind::Series, Some("book_tag")) if room => &[
            ROOM_BOOK_TAG,
            ("t.value", Some("json_each(agg.tags_json) t WHERE 1=1")),
        ],
        (Kind::Series, Some("book_tag")) => {
            &[("t.value", Some("json_each(agg.tags_json) t WHERE 1=1"))]
        }
        (Kind::Series, Some("tag")) if room => &[
            ROOM_BOOK_TAG,
            ("t.tag", Some("series_tag t WHERE t.series_id=s.id")),
            ("t.value", Some("json_each(agg.tags_json) t WHERE 1=1")),
        ],
        (Kind::Series, Some("tag")) => &[
            ("t.tag", Some("series_tag t WHERE t.series_id=s.id")),
            ("t.value", Some("json_each(agg.tags_json) t WHERE 1=1")),
        ],
        _ => &[],
    };
    q.push("(0");
    if !text.is_empty() && !glob.is_some_and(|glob| glob.starts_with(['*', '?'])) {
        for &(column, from) in targets {
            q.push(" OR ");
            if let Some(from) = from {
                q.push("EXISTS(SELECT 1 FROM ").push(from).push(" AND ");
            }
            if let Some(glob) = glob {
                let prefix = if book_language { "language:" } else { "" };
                q.push("lower(coalesce(")
                    .push(column)
                    .push(",'')) GLOB ")
                    .push_bind(format!("*{prefix}{}*", glob.to_ascii_lowercase()));
            } else {
                let text = if book_language {
                    format!("language:{text}")
                } else {
                    text.to_owned()
                };
                q.push("instr(lower(coalesce(")
                    .push(column)
                    .push(",'')),lower(")
                    .push_bind(text)
                    .push("))>0");
            }
            if from.is_some() {
                q.push(")");
            }
        }
    }
    q.push(")");
}
