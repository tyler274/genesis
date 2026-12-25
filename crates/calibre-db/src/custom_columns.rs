//! Custom column discovery and typed read/write API using `sea_query`
//! against Calibre's `custom_column_N` / `books_custom_column_N_link` schema.

use std::collections::BTreeMap;

use sea_orm::sea_query::{Alias, Expr, ExprTrait, Order, Query};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, FromQueryResult,
    QueryFilter, QueryOrder, Set, Statement, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::entities::{books, custom_columns};
use crate::error::{Error, Result};
use crate::library::{Library, mark_metadata_dirtied};

/// Metadata describing a Calibre custom column registered in `custom_columns`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomColumn {
    pub id: i64,
    pub label: String,
    pub name: String,
    pub datatype: String,
    pub mark_for_delete: bool,
    pub editable: bool,
    pub display: JsonValue,
    pub is_multiple: bool,
    pub normalized: bool,
}

impl CustomColumn {
    /// SQLite table name storing values for this custom column.
    pub fn value_table(&self) -> String {
        format!("custom_column_{}", self.id)
    }

    /// SQLite link table name (only present for normalized custom columns).
    pub fn link_table(&self) -> String {
        format!("books_custom_column_{}_link", self.id)
    }

    fn from_model(m: custom_columns::Model) -> Self {
        let display = serde_json::from_str(&m.display).unwrap_or(JsonValue::Object(Default::default()));
        Self {
            id: m.id,
            label: m.label,
            name: m.name,
            datatype: m.datatype,
            mark_for_delete: m.mark_for_delete,
            editable: m.editable,
            display,
            is_multiple: m.is_multiple,
            normalized: m.normalized,
        }
    }
}

/// Typed value stored in a Calibre custom column for a single book.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum CustomColumnValue {
    Text(String),
    Multiple(Vec<String>),
    Int(i64),
    Float(f64),
    Bool(bool),
    DateTime(String),
    Series { name: String, index: f64 },
    Rating(i64),
    Null,
}

#[derive(Debug, FromQueryResult)]
struct TextLinkRow {
    book: i64,
    value: String,
}

#[derive(Debug, FromQueryResult)]
struct SeriesLinkRow {
    book: i64,
    value: String,
    extra: Option<f64>,
}

#[derive(Debug, FromQueryResult)]
struct IntLinkRow {
    book: i64,
    value: i64,
}

#[derive(Debug, FromQueryResult)]
struct FloatDirectRow {
    book: i64,
    value: f64,
}

#[derive(Debug, FromQueryResult)]
struct IdRow {
    id: i64,
}

fn validate_label(label: &str) -> Result<()> {
    if label.is_empty() {
        return Err(Error::InvalidInput("custom column label cannot be empty".into()));
    }
    let mut chars = label.chars();
    let first = chars.next().unwrap();
    if !first.is_ascii_lowercase() {
        return Err(Error::InvalidInput(format!(
            "custom column label '{label}' must start with a lowercase ASCII letter"
        )));
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
        return Err(Error::InvalidInput(format!(
            "custom column label '{label}' must contain only lowercase letters, digits, and underscores"
        )));
    }
    if label.ends_with("_index") {
        return Err(Error::InvalidInput(format!(
            "custom column label '{label}' must not end with '_index'"
        )));
    }
    Ok(())
}

fn validate_datatype(datatype: &str) -> Result<(bool, bool, &'static str, &'static str)> {
    // Returns (normalized, can_be_multiple, sqlite_type, collation).
    match datatype {
        "text" => Ok((true, true, "TEXT", "COLLATE NOCASE")),
        "enumeration" => Ok((true, false, "TEXT", "COLLATE NOCASE")),
        "series" => Ok((true, false, "TEXT", "COLLATE NOCASE")),
        "rating" => Ok((true, false, "INT", "")),
        "comments" => Ok((false, false, "TEXT", "COLLATE NOCASE")),
        "composite" => Ok((false, true, "TEXT", "COLLATE NOCASE")),
        "int" => Ok((false, false, "INT", "")),
        "float" => Ok((false, false, "REAL", "")),
        "bool" => Ok((false, false, "BOOL", "")),
        "datetime" => Ok((false, false, "timestamp", "")),
        other => Err(Error::InvalidInput(format!(
            "unsupported custom column datatype '{other}'"
        ))),
    }
}

async fn find_custom_column<C: ConnectionTrait>(conn: &C, label: &str) -> Result<CustomColumn> {
    let clean = label.trim().trim_start_matches('#');
    let model = custom_columns::Entity::find()
        .filter(custom_columns::Column::Label.eq(clean))
        .one(conn)
        .await?
        .ok_or_else(|| Error::InvalidInput(format!("custom column '#{clean}' not found")))?;
    Ok(CustomColumn::from_model(model))
}

impl Library {
    /// List all custom columns defined in `custom_columns`, ordered by ID.
    pub async fn list_custom_columns(&self) -> Result<Vec<CustomColumn>> {
        let rows = custom_columns::Entity::find()
            .order_by_asc(custom_columns::Column::Id)
            .all(self.db())
            .await?;
        Ok(rows.into_iter().map(CustomColumn::from_model).collect())
    }

    /// Create a new Calibre-compatible custom column and its backing SQLite tables/triggers.
    pub async fn create_custom_column(
        &self,
        label: &str,
        name: &str,
        datatype: &str,
        is_multiple: bool,
        display: Option<JsonValue>,
    ) -> Result<CustomColumn> {
        let label = label.trim().trim_start_matches('#');
        validate_label(label)?;
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::InvalidInput("custom column name cannot be empty".into()));
        }
        let dt = datatype.trim().to_ascii_lowercase();
        let (normalized, can_multi, sql_type, collate) = validate_datatype(&dt)?;
        let effective_multi = is_multiple && can_multi;
        let display_val = display.unwrap_or_else(|| JsonValue::Object(Default::default()));
        let display_json = serde_json::to_string(&display_val)?;

        let txn = self.db().begin().await?;
        let exists = custom_columns::Entity::find()
            .filter(custom_columns::Column::Label.eq(label))
            .one(&txn)
            .await?;
        if exists.is_some() {
            return Err(Error::InvalidInput(format!(
                "custom column '#{label}' already exists"
            )));
        }

        let inserted = custom_columns::ActiveModel {
            label: Set(label.to_string()),
            name: Set(name.to_string()),
            datatype: Set(dt.clone()),
            mark_for_delete: Set(false),
            editable: Set(true),
            display: Set(display_json),
            is_multiple: Set(effective_multi),
            normalized: Set(normalized),
            ..Default::default()
        }
        .insert(&txn)
        .await?;

        let table = format!("custom_column_{}", inserted.id);
        let lt = format!("books_custom_column_{}_link", inserted.id);

        if normalized {
            let extra_col = if dt == "series" { "extra REAL," } else { "" };
            let ddl = format!(
                "CREATE TABLE {table}(id INTEGER PRIMARY KEY AUTOINCREMENT, value {sql_type} NOT NULL {collate}, link TEXT NOT NULL DEFAULT '', UNIQUE(value));\n\
                 CREATE INDEX {table}_idx ON {table} (value {collate});\n\
                 CREATE TABLE {lt}(id INTEGER PRIMARY KEY AUTOINCREMENT, book INTEGER NOT NULL, value INTEGER NOT NULL, {extra_col} UNIQUE(book, value));\n\
                 CREATE INDEX {lt}_aidx ON {lt} (value);\n\
                 CREATE INDEX {lt}_bidx ON {lt} (book);\n\
                 CREATE TRIGGER fkc_insert_{lt} BEFORE INSERT ON {lt} BEGIN\n\
                   SELECT CASE\n\
                     WHEN (SELECT id FROM books WHERE id=NEW.book) IS NULL THEN RAISE(ABORT, 'Foreign key violation: book not in books')\n\
                     WHEN (SELECT id FROM {table} WHERE id=NEW.value) IS NULL THEN RAISE(ABORT, 'Foreign key violation: value not in {table}')\n\
                   END;\n\
                 END;\n\
                 CREATE TRIGGER fkc_delete_{lt} AFTER DELETE ON {table} BEGIN\n\
                   DELETE FROM {lt} WHERE value=OLD.id;\n\
                 END;"
            );
            txn.execute_raw(Statement::from_string(DbBackend::Sqlite, ddl))
                .await?;
        } else {
            let ddl = format!(
                "CREATE TABLE {table}(id INTEGER PRIMARY KEY AUTOINCREMENT, book INTEGER, value {sql_type} NOT NULL {collate}, UNIQUE(book));\n\
                 CREATE INDEX {table}_idx ON {table} (book);\n\
                 CREATE TRIGGER fkc_insert_{table} BEFORE INSERT ON {table} BEGIN\n\
                   SELECT CASE\n\
                     WHEN (SELECT id FROM books WHERE id=NEW.book) IS NULL THEN RAISE(ABORT, 'Foreign key violation: book not in books')\n\
                   END;\n\
                 END;\n\
                 CREATE TRIGGER fkc_update_{table} BEFORE UPDATE OF book ON {table} BEGIN\n\
                   SELECT CASE\n\
                     WHEN (SELECT id FROM books WHERE id=NEW.book) IS NULL THEN RAISE(ABORT, 'Foreign key violation: book not in books')\n\
                   END;\n\
                 END;"
            );
            txn.execute_raw(Statement::from_string(DbBackend::Sqlite, ddl))
                .await?;
        }

        txn.commit().await?;
        Ok(CustomColumn::from_model(inserted))
    }

    /// Read all populated values for custom column `label` (with or without leading `#`),
    /// keyed by `book_id`.
    pub async fn get_custom_values(&self, label: &str) -> Result<BTreeMap<i64, CustomColumnValue>> {
        let col = find_custom_column(self.db(), label).await?;
        let val_tbl = Alias::new(col.value_table());
        let link_tbl = Alias::new(col.link_table());
        let mut out: BTreeMap<i64, CustomColumnValue> = BTreeMap::new();

        if col.normalized {
            match col.datatype.as_str() {
                "series" => {
                    let stmt = Query::select()
                        .column((link_tbl.clone(), Alias::new("book")))
                        .column((val_tbl.clone(), Alias::new("value")))
                        .column((link_tbl.clone(), Alias::new("extra")))
                        .from(link_tbl.clone())
                        .inner_join(
                            val_tbl.clone(),
                            Expr::col((link_tbl.clone(), Alias::new("value")))
                                .equals((val_tbl.clone(), Alias::new("id"))),
                        )
                        .order_by((link_tbl, Alias::new("id")), Order::Asc)
                        .to_owned();
                    let rows = SeriesLinkRow::find_by_statement(DbBackend::Sqlite.build(&stmt))
                        .all(self.db())
                        .await?;
                    for r in rows {
                        out.insert(
                            r.book,
                            CustomColumnValue::Series {
                                name: r.value,
                                index: r.extra.unwrap_or(1.0),
                            },
                        );
                    }
                }
                "rating" => {
                    let stmt = Query::select()
                        .column((link_tbl.clone(), Alias::new("book")))
                        .column((val_tbl.clone(), Alias::new("value")))
                        .from(link_tbl.clone())
                        .inner_join(
                            val_tbl.clone(),
                            Expr::col((link_tbl.clone(), Alias::new("value")))
                                .equals((val_tbl, Alias::new("id"))),
                        )
                        .to_owned();
                    let rows = IntLinkRow::find_by_statement(DbBackend::Sqlite.build(&stmt))
                        .all(self.db())
                        .await?;
                    for r in rows {
                        out.insert(r.book, CustomColumnValue::Rating(r.value));
                    }
                }
                _ => {
                    let stmt = Query::select()
                        .column((link_tbl.clone(), Alias::new("book")))
                        .column((val_tbl.clone(), Alias::new("value")))
                        .from(link_tbl.clone())
                        .inner_join(
                            val_tbl.clone(),
                            Expr::col((link_tbl.clone(), Alias::new("value")))
                                .equals((val_tbl, Alias::new("id"))),
                        )
                        .order_by((link_tbl, Alias::new("id")), Order::Asc)
                        .to_owned();
                    let rows = TextLinkRow::find_by_statement(DbBackend::Sqlite.build(&stmt))
                        .all(self.db())
                        .await?;
                    if col.is_multiple {
                        let mut grouped: BTreeMap<i64, Vec<String>> = BTreeMap::new();
                        for r in rows {
                            grouped.entry(r.book).or_default().push(r.value);
                        }
                        for (book_id, vals) in grouped {
                            out.insert(book_id, CustomColumnValue::Multiple(vals));
                        }
                    } else {
                        for r in rows {
                            out.insert(r.book, CustomColumnValue::Text(r.value));
                        }
                    }
                }
            }
        } else {
            match col.datatype.as_str() {
                "int" => {
                    let stmt = Query::select()
                        .column(Alias::new("book"))
                        .column(Alias::new("value"))
                        .from(val_tbl)
                        .to_owned();
                    let rows = IntLinkRow::find_by_statement(DbBackend::Sqlite.build(&stmt))
                        .all(self.db())
                        .await?;
                    for r in rows {
                        out.insert(r.book, CustomColumnValue::Int(r.value));
                    }
                }
                "bool" => {
                    let stmt = Query::select()
                        .column(Alias::new("book"))
                        .column(Alias::new("value"))
                        .from(val_tbl)
                        .to_owned();
                    let rows = IntLinkRow::find_by_statement(DbBackend::Sqlite.build(&stmt))
                        .all(self.db())
                        .await?;
                    for r in rows {
                        out.insert(r.book, CustomColumnValue::Bool(r.value != 0));
                    }
                }
                "float" => {
                    let stmt = Query::select()
                        .column(Alias::new("book"))
                        .column(Alias::new("value"))
                        .from(val_tbl)
                        .to_owned();
                    let rows = FloatDirectRow::find_by_statement(DbBackend::Sqlite.build(&stmt))
                        .all(self.db())
                        .await?;
                    for r in rows {
                        out.insert(r.book, CustomColumnValue::Float(r.value));
                    }
                }
                "datetime" => {
                    let stmt = Query::select()
                        .column(Alias::new("book"))
                        .column(Alias::new("value"))
                        .from(val_tbl)
                        .to_owned();
                    let rows = TextLinkRow::find_by_statement(DbBackend::Sqlite.build(&stmt))
                        .all(self.db())
                        .await?;
                    for r in rows {
                        out.insert(r.book, CustomColumnValue::DateTime(r.value));
                    }
                }
                _ => {
                    let stmt = Query::select()
                        .column(Alias::new("book"))
                        .column(Alias::new("value"))
                        .from(val_tbl)
                        .to_owned();
                    let rows = TextLinkRow::find_by_statement(DbBackend::Sqlite.build(&stmt))
                        .all(self.db())
                        .await?;
                    for r in rows {
                        out.insert(r.book, CustomColumnValue::Text(r.value));
                    }
                }
            }
        }
        Ok(out)
    }

    /// Set (or clear with [`CustomColumnValue::Null`]) a custom column value for `book_id`.
    pub async fn set_custom_value(
        &self,
        book_id: i64,
        label: &str,
        value: CustomColumnValue,
    ) -> Result<()> {
        books::Entity::find_by_id(book_id)
            .one(self.db())
            .await?
            .ok_or(Error::BookNotFound(book_id))?;

        let txn = self.db().begin().await?;
        let col = find_custom_column(&txn, label).await?;
        let val_tbl = Alias::new(col.value_table());
        let link_tbl = Alias::new(col.link_table());

        if col.normalized {
            // Clear existing link(s) for this book.
            let del = Query::delete()
                .from_table(link_tbl.clone())
                .and_where(Expr::col(Alias::new("book")).eq(book_id))
                .to_owned();
            txn.execute_raw(DbBackend::Sqlite.build(&del)).await?;

            match (col.datatype.as_str(), value) {
                (_, CustomColumnValue::Null) => {}
                ("series", CustomColumnValue::Series { name, index }) => {
                    let trimmed = name.trim();
                    if !trimmed.is_empty() {
                        let val_id = ensure_normalized_text_value(&txn, &val_tbl, trimmed).await?;
                        let ins = Query::insert()
                            .into_table(link_tbl)
                            .columns([Alias::new("book"), Alias::new("value"), Alias::new("extra")])
                            .values_panic([book_id.into(), val_id.into(), index.into()])
                            .to_owned();
                        txn.execute_raw(DbBackend::Sqlite.build(&ins)).await?;
                    }
                }
                ("rating", CustomColumnValue::Rating(r)) => {
                    if !(0..=10).contains(&r) {
                        return Err(Error::InvalidInput(format!(
                            "custom rating must be 0..=10, got {r}"
                        )));
                    }
                    let val_id = ensure_normalized_int_value(&txn, &val_tbl, r).await?;
                    let ins = Query::insert()
                        .into_table(link_tbl)
                        .columns([Alias::new("book"), Alias::new("value")])
                        .values_panic([book_id.into(), val_id.into()])
                        .to_owned();
                    txn.execute_raw(DbBackend::Sqlite.build(&ins)).await?;
                }
                ("text" | "enumeration", CustomColumnValue::Text(s)) => {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        let val_id = ensure_normalized_text_value(&txn, &val_tbl, trimmed).await?;
                        let ins = Query::insert()
                            .into_table(link_tbl)
                            .columns([Alias::new("book"), Alias::new("value")])
                            .values_panic([book_id.into(), val_id.into()])
                            .to_owned();
                        txn.execute_raw(DbBackend::Sqlite.build(&ins)).await?;
                    }
                }
                ("text", CustomColumnValue::Multiple(items)) if col.is_multiple => {
                    let mut seen = std::collections::HashSet::new();
                    for item in items {
                        let trimmed = item.trim();
                        if trimmed.is_empty() || !seen.insert(trimmed.to_lowercase()) {
                            continue;
                        }
                        let val_id = ensure_normalized_text_value(&txn, &val_tbl, trimmed).await?;
                        let ins = Query::insert()
                            .into_table(link_tbl.clone())
                            .columns([Alias::new("book"), Alias::new("value")])
                            .values_panic([book_id.into(), val_id.into()])
                            .to_owned();
                        txn.execute_raw(DbBackend::Sqlite.build(&ins)).await?;
                    }
                }
                (dt, other) => {
                    return Err(Error::InvalidInput(format!(
                        "value {other:?} is incompatible with custom column '#{}' (datatype={dt}, is_multiple={})",
                        col.label, col.is_multiple
                    )));
                }
            }
        } else {
            let del = Query::delete()
                .from_table(val_tbl.clone())
                .and_where(Expr::col(Alias::new("book")).eq(book_id))
                .to_owned();
            txn.execute_raw(DbBackend::Sqlite.build(&del)).await?;

            match (col.datatype.as_str(), value) {
                (_, CustomColumnValue::Null) => {}
                ("int", CustomColumnValue::Int(v)) => {
                    let ins = Query::insert()
                        .into_table(val_tbl)
                        .columns([Alias::new("book"), Alias::new("value")])
                        .values_panic([book_id.into(), v.into()])
                        .to_owned();
                    txn.execute_raw(DbBackend::Sqlite.build(&ins)).await?;
                }
                ("float", CustomColumnValue::Float(v)) => {
                    let ins = Query::insert()
                        .into_table(val_tbl)
                        .columns([Alias::new("book"), Alias::new("value")])
                        .values_panic([book_id.into(), v.into()])
                        .to_owned();
                    txn.execute_raw(DbBackend::Sqlite.build(&ins)).await?;
                }
                ("bool", CustomColumnValue::Bool(v)) => {
                    let ins = Query::insert()
                        .into_table(val_tbl)
                        .columns([Alias::new("book"), Alias::new("value")])
                        .values_panic([book_id.into(), i64::from(v).into()])
                        .to_owned();
                    txn.execute_raw(DbBackend::Sqlite.build(&ins)).await?;
                }
                ("datetime", CustomColumnValue::DateTime(s)) => {
                    let ins = Query::insert()
                        .into_table(val_tbl)
                        .columns([Alias::new("book"), Alias::new("value")])
                        .values_panic([book_id.into(), s.into()])
                        .to_owned();
                    txn.execute_raw(DbBackend::Sqlite.build(&ins)).await?;
                }
                ("comments" | "composite", CustomColumnValue::Text(s)) => {
                    let ins = Query::insert()
                        .into_table(val_tbl)
                        .columns([Alias::new("book"), Alias::new("value")])
                        .values_panic([book_id.into(), s.into()])
                        .to_owned();
                    txn.execute_raw(DbBackend::Sqlite.build(&ins)).await?;
                }
                (dt, other) => {
                    return Err(Error::InvalidInput(format!(
                        "value {other:?} is incompatible with custom column '#{}' (datatype={dt})",
                        col.label
                    )));
                }
            }
        }

        mark_metadata_dirtied(&txn, book_id).await?;
        txn.commit().await?;
        Ok(())
    }
}

async fn ensure_normalized_text_value<C: ConnectionTrait>(
    conn: &C,
    val_tbl: &Alias,
    value: &str,
) -> Result<i64> {
    let find = Query::select()
        .column(Alias::new("id"))
        .from(val_tbl.clone())
        .and_where(Expr::col(Alias::new("value")).eq(value))
        .to_owned();
    if let Some(row) = IdRow::find_by_statement(DbBackend::Sqlite.build(&find))
        .one(conn)
        .await?
    {
        return Ok(row.id);
    }
    let ins = Query::insert()
        .into_table(val_tbl.clone())
        .columns([Alias::new("value"), Alias::new("link")])
        .values_panic([value.into(), "".into()])
        .to_owned();
    let res = conn.execute_raw(DbBackend::Sqlite.build(&ins)).await?;
    Ok(res.last_insert_id() as i64)
}

async fn ensure_normalized_int_value<C: ConnectionTrait>(
    conn: &C,
    val_tbl: &Alias,
    value: i64,
) -> Result<i64> {
    let find = Query::select()
        .column(Alias::new("id"))
        .from(val_tbl.clone())
        .and_where(Expr::col(Alias::new("value")).eq(value))
        .to_owned();
    if let Some(row) = IdRow::find_by_statement(DbBackend::Sqlite.build(&find))
        .one(conn)
        .await?
    {
        return Ok(row.id);
    }
    let ins = Query::insert()
        .into_table(val_tbl.clone())
        .columns([Alias::new("value"), Alias::new("link")])
        .values_panic([value.into(), "".into()])
        .to_owned();
    let res = conn.execute_raw(DbBackend::Sqlite.build(&ins)).await?;
    Ok(res.last_insert_id() as i64)
}
