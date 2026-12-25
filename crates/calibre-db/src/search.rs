//! Calibre search query parser compiling to typed `sea_orm::Condition` / `sea_query::Expr`.
//!
//! Supports `author:`, `tag:`, `series:`, `formats:`, `title:`, `publisher:`, `id:`,
//! quoted phrases, exact-match prefix (`=`), boolean `AND`/`OR`/`NOT` (and leading `-`),
//! parenthesized grouping, and bare full-metadata terms.
//!
//! Also includes a typed `FromQueryResult` + `sea-query` helper for FTS5 virtual tables
//! (`annotations_fts` / `books_fts` when present).

use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait, Func, Order, Query, SelectStatement};
use sea_orm::{ColumnTrait, FromQueryResult};
use serde::{Deserialize, Serialize};

use crate::entities::{
    authors, books, books_authors_link, books_languages_link, books_publishers_link,
    books_ratings_link, books_series_link, books_tags_link, comments, data, identifiers,
    languages, publishers, ratings, series, tags,
};
use crate::error::{Error, Result};

/// Parsed Calibre search AST node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchExpr {
    /// Logical AND of two sub-expressions.
    And(Box<SearchExpr>, Box<SearchExpr>),
    /// Logical OR of two sub-expressions.
    Or(Box<SearchExpr>, Box<SearchExpr>),
    /// Logical NOT of a sub-expression.
    Not(Box<SearchExpr>),
    /// Match a single field term (e.g. `author:"Frank Herbert"`).
    Field {
        field: SearchField,
        value: String,
        exact: bool,
    },
    /// Match a bare term across title, authors, tags, series, publisher, and comments.
    Any { value: String, exact: bool },
}

/// Supported search fields mirroring Calibre's search syntax.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchField {
    Title,
    Author,
    Tag,
    Series,
    Formats,
    Publisher,
    Id,
    Rating,
    Languages,
    Cover,
    Comments,
    Pubdate,
    Identifiers,
    Size,
}

/// Typed result row for FTS5 virtual table queries.
#[derive(Debug, Clone, PartialEq, Eq, FromQueryResult, Serialize, Deserialize)]
pub struct FtsHit {
    pub id: i64,
    pub book: i64,
    pub format: String,
    pub snippet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    LParen,
    RParen,
    And,
    Or,
    Not,
    Dash,
    Term {
        field: Option<SearchField>,
        value: String,
        exact: bool,
    },
}

/// Parse a Calibre search string into a [`SearchExpr`] AST.
///
/// Returns `Ok(None)` for empty/whitespace-only queries.
pub fn parse_search(input: &str) -> Result<Option<SearchExpr>> {
    let tokens = tokenize(input)?;
    if tokens.is_empty() {
        return Ok(None);
    }
    let mut parser = Parser { tokens, pos: 0 };
    let expr = parser.parse_or()?;
    if parser.pos < parser.tokens.len() {
        return Err(Error::InvalidQuery(format!(
            "unexpected token {:?} near position {}",
            parser.tokens[parser.pos], parser.pos
        )));
    }
    Ok(Some(expr))
}

/// Parse and compile a Calibre search string directly into a typed [`Condition`]
/// suitable for `books::Entity::find().filter(cond)`.
pub fn compile_search(input: &str) -> Result<Option<Condition>> {
    let Some(expr) = parse_search(input)? else {
        return Ok(None);
    };
    Ok(Some(compile_expr(&expr)?))
}

/// Compile a [`SearchExpr`] AST into a typed [`Condition`] targeting `books::Entity`.
pub fn compile_expr(expr: &SearchExpr) -> Result<Condition> {
    match expr {
        SearchExpr::And(lhs, rhs) => Ok(Condition::all()
            .add(compile_expr(lhs)?)
            .add(compile_expr(rhs)?)),
        SearchExpr::Or(lhs, rhs) => Ok(Condition::any()
            .add(compile_expr(lhs)?)
            .add(compile_expr(rhs)?)),
        SearchExpr::Not(inner) => Ok(Condition::all().add(compile_expr(inner)?).not()),
        SearchExpr::Field {
            field,
            value,
            exact,
        } => compile_field(*field, value, *exact),
        SearchExpr::Any { value, exact } => {
            let mut any = Condition::any();
            any = any.add(text_match(
                Expr::col((books::Entity, books::Column::Title)),
                value,
                *exact,
            ));
            any = any.add(author_subquery(value, *exact));
            any = any.add(tag_subquery(value, *exact));
            any = any.add(series_subquery(value, *exact));
            any = any.add(publisher_subquery(value, *exact));
            any = any.add(comment_subquery(value, *exact));
            Ok(any)
        }
    }
}

/// Build a typed `sea-query` FTS5 query against `annotations_fts` (in `metadata.db`)
/// or `books_fts` / `books_fts_stemmed` (in `full-text-search.db`).
///
/// The match expression is always passed as a bound parameter, never interpolated.
pub fn build_fts5_query(
    table: &str,
    match_query: &str,
    is_annotations: bool,
    limit: u64,
) -> SelectStatement {
    let fts_table = Alias::new(table);
    let content_table = if is_annotations {
        Alias::new("annotations")
    } else {
        Alias::new("books_text")
    };

    let snippet_expr = Func::cust(Alias::new("snippet"))
        .arg(Expr::col(fts_table.clone()))
        .arg(0i32)
        .arg("[")
        .arg("]")
        .arg("...")
        .arg(12i32);

    let mut select = Query::select();
    select
        .column((content_table.clone(), Alias::new("id")))
        .column((content_table.clone(), Alias::new("book")))
        .column((content_table.clone(), Alias::new("format")))
        .expr_as(snippet_expr, Alias::new("snippet"))
        .from(fts_table.clone())
        .inner_join(
            content_table.clone(),
            Expr::col((content_table.clone(), Alias::new("id")))
                .equals((fts_table.clone(), Alias::new("rowid"))),
        )
        .and_where(
            Expr::col(fts_table.clone())
                .binary(sea_orm::sea_query::BinOper::Custom("MATCH"), Expr::val(match_query)),
        )
        .order_by_expr(Expr::col((fts_table, Alias::new("rank"))), Order::Asc)
        .limit(limit);
    select
}

fn compile_field(field: SearchField, value: &str, exact: bool) -> Result<Condition> {
    let cond = match field {
        SearchField::Title => Condition::all().add(text_match(
            Expr::col((books::Entity, books::Column::Title)),
            value,
            exact,
        )),
        SearchField::Author => Condition::all().add(author_subquery(value, exact)),
        SearchField::Tag => Condition::all().add(tag_subquery(value, exact)),
        SearchField::Series => compile_series(value, exact),
        SearchField::Publisher => Condition::all().add(publisher_subquery(value, exact)),
        SearchField::Formats => {
            let sub = Query::select()
                .column(data::Column::Book)
                .from(data::Entity)
                .and_where(text_match(
                    Expr::col(data::Column::Format),
                    &value.to_ascii_uppercase(),
                    true,
                ))
                .to_owned();
            Condition::all().add(books::Column::Id.in_subquery(sub))
        }
        SearchField::Id => compile_id(value, exact)?,
        SearchField::Rating => compile_rating(value, exact)?,
        SearchField::Languages => Condition::all().add(language_subquery(value, exact)),
        SearchField::Cover => compile_cover(value)?,
        SearchField::Comments => compile_comments(value, exact),
        SearchField::Pubdate => compile_pubdate(value, exact)?,
        SearchField::Identifiers => compile_identifiers(value, exact),
        SearchField::Size => compile_size(value, exact)?,
    };
    Ok(cond)
}

fn split_comparison(raw: &str, exact: bool) -> (&'static str, &str) {
    let trimmed = raw.trim();
    if exact {
        ("=", trimmed)
    } else if let Some(rest) = trimmed.strip_prefix(">=") {
        (">=", rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix("<=") {
        ("<=", rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix('>') {
        (">", rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix('<') {
        ("<", rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix('=') {
        ("=", rest.trim())
    } else {
        ("=", trimmed)
    }
}

fn compile_id(raw: &str, exact: bool) -> Result<Condition> {
    let (op, num_str) = split_comparison(raw, exact);
    let id = num_str
        .parse::<i64>()
        .map_err(|_| Error::InvalidQuery(format!("invalid book id '{raw}'")))?;
    let expr = match op {
        ">=" => books::Column::Id.gte(id),
        "<=" => books::Column::Id.lte(id),
        ">" => books::Column::Id.gt(id),
        "<" => books::Column::Id.lt(id),
        _ => books::Column::Id.eq(id),
    };
    Ok(Condition::all().add(expr))
}

fn compile_series(raw: &str, exact: bool) -> Condition {
    let trimmed = raw.trim();
    if !exact && trimmed.eq_ignore_ascii_case("true") {
        let sub = Query::select()
            .column(books_series_link::Column::Book)
            .from(books_series_link::Entity)
            .to_owned();
        return Condition::all().add(books::Column::Id.in_subquery(sub));
    }
    if !exact && trimmed.eq_ignore_ascii_case("false") {
        let sub = Query::select()
            .column(books_series_link::Column::Book)
            .from(books_series_link::Entity)
            .to_owned();
        return Condition::all().add(books::Column::Id.not_in_subquery(sub));
    }
    Condition::all().add(series_subquery(trimmed, exact))
}

fn compile_cover(raw: &str) -> Result<Condition> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" => Ok(Condition::all().add(books::Column::HasCover.eq(true))),
        "false" | "no" | "0" => Ok(Condition::any()
            .add(books::Column::HasCover.is_null())
            .add(books::Column::HasCover.eq(false))),
        other => Err(Error::InvalidQuery(format!(
            "invalid cover boolean '{other}' (expected true/false)"
        ))),
    }
}

fn compile_comments(raw: &str, exact: bool) -> Condition {
    let trimmed = raw.trim();
    if !exact && trimmed.eq_ignore_ascii_case("true") {
        let sub = Query::select()
            .column(comments::Column::Book)
            .from(comments::Entity)
            .and_where(Expr::col(comments::Column::Text).ne(""))
            .to_owned();
        return Condition::all().add(books::Column::Id.in_subquery(sub));
    }
    if !exact && trimmed.eq_ignore_ascii_case("false") {
        let sub = Query::select()
            .column(comments::Column::Book)
            .from(comments::Entity)
            .and_where(Expr::col(comments::Column::Text).ne(""))
            .to_owned();
        return Condition::all().add(books::Column::Id.not_in_subquery(sub));
    }
    Condition::all().add(comment_subquery(trimmed, exact))
}

fn compile_pubdate(raw: &str, exact: bool) -> Result<Condition> {
    let trimmed = raw.trim();
    let sentinel = "0101-01-01";
    if trimmed.eq_ignore_ascii_case("true") {
        return Ok(Condition::all()
            .add(books::Column::Pubdate.is_not_null())
            .add(Expr::col(books::Column::Pubdate).not_like(format!("{sentinel}%"))));
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return Ok(Condition::any()
            .add(books::Column::Pubdate.is_null())
            .add(Expr::col(books::Column::Pubdate).like(format!("{sentinel}%"))));
    }
    let (op, date_str) = split_comparison(trimmed, exact);
    if date_str.is_empty() || !date_str.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return Err(Error::InvalidQuery(format!(
            "invalid pubdate value '{raw}'"
        )));
    }
    // Normalize YYYY or YYYY-MM or YYYY-MM-DD prefixes for lexicographical SQLite comparison.
    let lo = if date_str.len() == 4 {
        format!("{date_str}-01-01")
    } else if date_str.len() == 7 {
        format!("{date_str}-01")
    } else {
        date_str.to_string()
    };
    let hi = if date_str.len() == 4 {
        format!("{date_str}-12-31 23:59:59")
    } else if date_str.len() == 7 {
        format!("{date_str}-31 23:59:59")
    } else if date_str.len() == 10 {
        format!("{date_str} 23:59:59")
    } else {
        date_str.to_string()
    };
    let base = Condition::all()
        .add(books::Column::Pubdate.is_not_null())
        .add(Expr::col(books::Column::Pubdate).not_like(format!("{sentinel}%")));
    let cmp = match op {
        ">=" => books::Column::Pubdate.gte(lo),
        ">" => books::Column::Pubdate.gt(hi),
        "<=" => books::Column::Pubdate.lte(hi),
        "<" => books::Column::Pubdate.lt(lo),
        _ => Expr::col(books::Column::Pubdate).like(format!("{date_str}%")),
    };
    Ok(base.add(cmp))
}

fn compile_identifiers(raw: &str, exact: bool) -> Condition {
    let trimmed = raw.trim();
    if !exact && trimmed.eq_ignore_ascii_case("true") {
        let sub = Query::select()
            .column(identifiers::Column::Book)
            .from(identifiers::Entity)
            .to_owned();
        return Condition::all().add(books::Column::Id.in_subquery(sub));
    }
    if !exact && trimmed.eq_ignore_ascii_case("false") {
        let sub = Query::select()
            .column(identifiers::Column::Book)
            .from(identifiers::Entity)
            .to_owned();
        return Condition::all().add(books::Column::Id.not_in_subquery(sub));
    }
    let mut sub = Query::select();
    sub.column(identifiers::Column::Book)
        .from(identifiers::Entity);
    if let Some((kind, val)) = trimmed.split_once(':') {
        sub.and_where(text_match(
            Expr::col(identifiers::Column::IdType),
            kind.trim(),
            true,
        ));
        if !val.trim().is_empty() {
            sub.and_where(text_match(
                Expr::col(identifiers::Column::Val),
                val.trim(),
                exact,
            ));
        }
    } else {
        sub.cond_where(
            Condition::any()
                .add(text_match(
                    Expr::col(identifiers::Column::IdType),
                    trimmed,
                    exact,
                ))
                .add(text_match(
                    Expr::col(identifiers::Column::Val),
                    trimmed,
                    exact,
                )),
        );
    }
    Condition::all().add(books::Column::Id.in_subquery(sub.to_owned()))
}

fn compile_size(raw: &str, exact: bool) -> Result<Condition> {
    let (op, num_str) = split_comparison(raw, exact);
    let size = num_str
        .parse::<i64>()
        .map_err(|_| Error::InvalidQuery(format!("invalid size value '{raw}'")))?;
    let cmp = match op {
        ">=" => data::Column::UncompressedSize.gte(size),
        "<=" => data::Column::UncompressedSize.lte(size),
        ">" => data::Column::UncompressedSize.gt(size),
        "<" => data::Column::UncompressedSize.lt(size),
        _ => data::Column::UncompressedSize.eq(size),
    };
    let sub = Query::select()
        .column(data::Column::Book)
        .from(data::Entity)
        .and_where(cmp)
        .to_owned();
    Ok(Condition::all().add(books::Column::Id.in_subquery(sub)))
}

fn compile_rating(raw: &str, exact: bool) -> Result<Condition> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("true") {
        let rated_books = Query::select()
            .column(books_ratings_link::Column::Book)
            .from(books_ratings_link::Entity)
            .inner_join(
                ratings::Entity,
                Expr::col((books_ratings_link::Entity, books_ratings_link::Column::Rating))
                    .equals((ratings::Entity, ratings::Column::Id)),
            )
            .and_where(ratings::Column::Rating.gt(0i64))
            .to_owned();
        return Ok(Condition::all().add(books::Column::Id.in_subquery(rated_books)));
    }
    if trimmed.eq_ignore_ascii_case("false") {
        let rated_books = Query::select()
            .column(books_ratings_link::Column::Book)
            .from(books_ratings_link::Entity)
            .inner_join(
                ratings::Entity,
                Expr::col((books_ratings_link::Entity, books_ratings_link::Column::Rating))
                    .equals((ratings::Entity, ratings::Column::Id)),
            )
            .and_where(ratings::Column::Rating.gt(0i64))
            .to_owned();
        return Ok(Condition::all().add(books::Column::Id.not_in_subquery(rated_books)));
    }

    let (op, num_str) = if exact {
        ("=", trimmed)
    } else if let Some(rest) = trimmed.strip_prefix(">=") {
        (">=", rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix("<=") {
        ("<=", rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix('>') {
        (">", rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix('<') {
        ("<", rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix('=') {
        ("=", rest.trim())
    } else {
        ("=", trimmed)
    };

    let target = num_str
        .parse::<i64>()
        .map_err(|_| Error::InvalidQuery(format!("invalid rating value '{raw}'")))?;
    if !(0..=10).contains(&target) {
        return Err(Error::InvalidQuery(format!(
            "rating must be between 0 and 10, got {target}"
        )));
    }

    let rating_expr = match op {
        ">=" => ratings::Column::Rating.gte(target),
        "<=" => ratings::Column::Rating.lte(target),
        ">" => ratings::Column::Rating.gt(target),
        "<" => ratings::Column::Rating.lt(target),
        _ => ratings::Column::Rating.eq(target),
    };

    let rating_ids = Query::select()
        .column(ratings::Column::Id)
        .from(ratings::Entity)
        .and_where(rating_expr)
        .to_owned();
    let book_ids = Query::select()
        .column(books_ratings_link::Column::Book)
        .from(books_ratings_link::Entity)
        .and_where(books_ratings_link::Column::Rating.in_subquery(rating_ids))
        .to_owned();
    Ok(Condition::all().add(books::Column::Id.in_subquery(book_ids)))
}

fn lower_expr(expr: Expr) -> Expr {
    Expr::expr(Func::lower(expr))
}

fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn text_match(col: Expr, value: &str, exact: bool) -> Expr {
    let needle = value.to_lowercase();
    if exact {
        lower_expr(col).eq(needle)
    } else {
        let pattern = format!("%{}%", escape_like(&needle));
        lower_expr(col).like(sea_orm::sea_query::LikeExpr::new(pattern).escape('\\'))
    }
}

fn author_subquery(value: &str, exact: bool) -> Expr {
    let author_ids = Query::select()
        .column(authors::Column::Id)
        .from(authors::Entity)
        .and_where(text_match(Expr::col(authors::Column::Name), value, exact))
        .to_owned();
    let book_ids = Query::select()
        .column(books_authors_link::Column::Book)
        .from(books_authors_link::Entity)
        .and_where(books_authors_link::Column::Author.in_subquery(author_ids))
        .to_owned();
    books::Column::Id.in_subquery(book_ids)
}

fn tag_subquery(value: &str, exact: bool) -> Expr {
    let tag_ids = Query::select()
        .column(tags::Column::Id)
        .from(tags::Entity)
        .and_where(text_match(Expr::col(tags::Column::Name), value, exact))
        .to_owned();
    let book_ids = Query::select()
        .column(books_tags_link::Column::Book)
        .from(books_tags_link::Entity)
        .and_where(books_tags_link::Column::Tag.in_subquery(tag_ids))
        .to_owned();
    books::Column::Id.in_subquery(book_ids)
}

fn series_subquery(value: &str, exact: bool) -> Expr {
    let series_ids = Query::select()
        .column(series::Column::Id)
        .from(series::Entity)
        .and_where(text_match(Expr::col(series::Column::Name), value, exact))
        .to_owned();
    let book_ids = Query::select()
        .column(books_series_link::Column::Book)
        .from(books_series_link::Entity)
        .and_where(books_series_link::Column::Series.in_subquery(series_ids))
        .to_owned();
    books::Column::Id.in_subquery(book_ids)
}

fn publisher_subquery(value: &str, exact: bool) -> Expr {
    let pub_ids = Query::select()
        .column(publishers::Column::Id)
        .from(publishers::Entity)
        .and_where(text_match(Expr::col(publishers::Column::Name), value, exact))
        .to_owned();
    let book_ids = Query::select()
        .column(books_publishers_link::Column::Book)
        .from(books_publishers_link::Entity)
        .and_where(books_publishers_link::Column::Publisher.in_subquery(pub_ids))
        .to_owned();
    books::Column::Id.in_subquery(book_ids)
}

fn comment_subquery(value: &str, exact: bool) -> Expr {
    let book_ids = Query::select()
        .column(comments::Column::Book)
        .from(comments::Entity)
        .and_where(text_match(Expr::col(comments::Column::Text), value, exact))
        .to_owned();
    books::Column::Id.in_subquery(book_ids)
}

fn language_subquery(value: &str, exact: bool) -> Expr {
    let lang_ids = Query::select()
        .column(languages::Column::Id)
        .from(languages::Entity)
        .and_where(text_match(Expr::col(languages::Column::LangCode), value, exact))
        .to_owned();
    let book_ids = Query::select()
        .column(books_languages_link::Column::Book)
        .from(books_languages_link::Entity)
        .and_where(books_languages_link::Column::LangCode.in_subquery(lang_ids))
        .to_owned();
    books::Column::Id.in_subquery(book_ids)
}

fn tokenize(input: &str) -> Result<Vec<Token>> {
    let mut chars = input.chars().peekable();
    let mut tokens = Vec::new();

    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        match ch {
            '(' => {
                chars.next();
                tokens.push(Token::LParen);
            }
            ')' => {
                chars.next();
                tokens.push(Token::RParen);
            }
            '-' => {
                chars.next();
                tokens.push(Token::Dash);
            }
            '"' => {
                let phrase = read_quoted(&mut chars)?;
                tokens.push(Token::Term {
                    field: None,
                    value: phrase,
                    exact: false,
                });
            }
            _ => {
                let word = read_bare_or_field(&mut chars)?;
                if let Some((prefix, rest)) = split_field_prefix(&word)
                    && let Some(field) = parse_field(prefix) {
                        let (exact, raw_val) = if let Some(stripped) = rest.strip_prefix('=') {
                            (true, stripped)
                        } else {
                            (false, rest)
                        };
                        let value = if raw_val.is_empty() && chars.peek() == Some(&'"') {
                            read_quoted(&mut chars)?
                        } else if let Some(stripped) = raw_val.strip_prefix('"') {
                            if let Some(end) = stripped.strip_suffix('"') {
                                end.to_string()
                            } else {
                                let mut s = stripped.to_string();
                                s.push_str(&read_until_quote(&mut chars)?);
                                s
                            }
                        } else {
                            raw_val.to_string()
                        };
                        tokens.push(Token::Term {
                            field: Some(field),
                            value,
                            exact,
                        });
                        continue;
                    }
                match word.to_ascii_uppercase().as_str() {
                    "AND" => tokens.push(Token::And),
                    "OR" => tokens.push(Token::Or),
                    "NOT" => tokens.push(Token::Not),
                    _ => {
                        let (exact, value) = if let Some(stripped) = word.strip_prefix('=') {
                            (true, stripped.to_string())
                        } else {
                            (false, word)
                        };
                        tokens.push(Token::Term {
                            field: None,
                            value,
                            exact,
                        });
                    }
                }
            }
        }
    }

    Ok(tokens)
}

fn read_quoted(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<String> {
    chars.next(); // consume opening quote
    read_until_quote(chars)
}

fn read_until_quote(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<String> {
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(esc) = chars.next() {
                    out.push(esc);
                } else {
                    return Err(Error::InvalidQuery("trailing backslash in quoted string".into()));
                }
            }
            '"' => return Ok(out),
            other => out.push(other),
        }
    }
    Err(Error::InvalidQuery("unterminated quoted string".into()))
}

fn read_bare_or_field(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<String> {
    let mut out = String::new();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() || c == '(' || c == ')' {
            break;
        }
        if c == '"' && !out.is_empty() {
            // Stop before opening quote of a field value like `author:"Frank Herbert"`.
            break;
        }
        chars.next();
        out.push(c);
    }
    Ok(out)
}

fn split_field_prefix(word: &str) -> Option<(&str, &str)> {
    let idx = word.find(':')?;
    if idx == 0 {
        return None;
    }
    Some((&word[..idx], &word[idx + 1..]))
}

fn parse_field(name: &str) -> Option<SearchField> {
    match name.to_ascii_lowercase().as_str() {
        "title" | "titles" => Some(SearchField::Title),
        "author" | "authors" => Some(SearchField::Author),
        "tag" | "tags" => Some(SearchField::Tag),
        "series" => Some(SearchField::Series),
        "format" | "formats" => Some(SearchField::Formats),
        "publisher" | "publishers" => Some(SearchField::Publisher),
        "id" => Some(SearchField::Id),
        "rating" | "ratings" => Some(SearchField::Rating),
        "language" | "languages" | "lang" => Some(SearchField::Languages),
        "cover" | "has_cover" => Some(SearchField::Cover),
        "comment" | "comments" => Some(SearchField::Comments),
        "pubdate" | "pub_date" => Some(SearchField::Pubdate),
        "identifier" | "identifiers" | "ids" => Some(SearchField::Identifiers),
        "size" => Some(SearchField::Size),
        _ => None,
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let tok = self.tokens.get(self.pos).cloned();
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn parse_or(&mut self) -> Result<SearchExpr> {
        let mut lhs = self.parse_and()?;
        while matches!(self.peek(), Some(Token::Or)) {
            self.next();
            let rhs = self.parse_and()?;
            lhs = SearchExpr::Or(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<SearchExpr> {
        let mut lhs = self.parse_not()?;
        loop {
            match self.peek() {
                Some(Token::And) => {
                    self.next();
                    let rhs = self.parse_not()?;
                    lhs = SearchExpr::And(Box::new(lhs), Box::new(rhs));
                }
                // Implicit AND between adjacent expressions (Calibre default).
                Some(Token::LParen | Token::Not | Token::Dash | Token::Term { .. }) => {
                    let rhs = self.parse_not()?;
                    lhs = SearchExpr::And(Box::new(lhs), Box::new(rhs));
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_not(&mut self) -> Result<SearchExpr> {
        if matches!(self.peek(), Some(Token::Not | Token::Dash)) {
            self.next();
            let inner = self.parse_not()?;
            return Ok(SearchExpr::Not(Box::new(inner)));
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<SearchExpr> {
        match self.next() {
            Some(Token::LParen) => {
                let expr = self.parse_or()?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err(Error::InvalidQuery("expected closing ')'".into()));
                }
                Ok(expr)
            }
            Some(Token::Term {
                field,
                value,
                exact,
            }) => match field {
                Some(field) => Ok(SearchExpr::Field {
                    field,
                    value,
                    exact,
                }),
                None => Ok(SearchExpr::Any { value, exact }),
            },
            Some(other) => Err(Error::InvalidQuery(format!("unexpected token {other:?}"))),
            None => Err(Error::InvalidQuery("unexpected end of query".into())),
        }
    }
}
