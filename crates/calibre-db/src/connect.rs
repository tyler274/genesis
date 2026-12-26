//! SeaORM SQLite connector registering Calibre's required SQL functions and collations.

use std::cmp::Ordering;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::path::Path;

use libsqlite3_sys::{
    SQLITE_DETERMINISTIC, SQLITE_OK, SQLITE_TRANSIENT, SQLITE_UTF8, sqlite3, sqlite3_context,
    sqlite3_create_function_v2, sqlite3_result_int64, sqlite3_result_null, sqlite3_result_text,
    sqlite3_value, sqlite3_value_text,
};
use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sea_orm::{DatabaseConnection, SqlxSqliteConnector};
use uuid::Uuid;

use crate::error::Result;
use crate::text::{author_to_author_sort, title_sort};

/// Open a Calibre SQLite database via SeaORM with all Calibre triggers' scalar functions
/// (`title_sort`, `author_to_author_sort`, `uuid4`, `books_list_filter`) and `PYNOCASE`
/// collation registered on every pooled connection.
pub async fn connect_sqlite(db_path: &Path, create_if_missing: bool) -> Result<DatabaseConnection> {
    let options = SqliteConnectOptions::new()
        .filename(db_path)
        .create_if_missing(create_if_missing)
        .journal_mode(SqliteJournalMode::Delete)
        .foreign_keys(true)
        .pragma("temp_store", "MEMORY")
        .pragma("cache_size", "-16000")
        .busy_timeout(std::time::Duration::from_secs(5));

    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                let mut handle = conn.lock_handle().await?;
                handle.create_collation("PYNOCASE", pynocase_cmp)?;
                let raw = handle.as_raw_handle();
                // SAFETY: `handle` holds an exclusive lock on the sqlite3 connection
                // for the duration of this closure; function names are static C strings.
                unsafe {
                    register_calibre_functions(raw.as_ptr())?;
                }
                Ok(())
            })
        })
        .connect_with(options)
        .await?;

    Ok(SqlxSqliteConnector::from_sqlx_sqlite_pool(pool))
}

fn pynocase_cmp(a: &str, b: &str) -> Ordering {
    a.to_lowercase().cmp(&b.to_lowercase())
}

unsafe fn register_calibre_functions(db: *mut sqlite3) -> sea_orm::sqlx::Result<()> {
    let rc = unsafe {
        sqlite3_create_function_v2(
            db,
            c"title_sort".as_ptr(),
            1,
            SQLITE_UTF8 | SQLITE_DETERMINISTIC,
            std::ptr::null_mut(),
            Some(sql_title_sort),
            None,
            None,
            None,
        )
    };
    if rc != SQLITE_OK {
        return Err(sea_orm::sqlx::Error::Protocol(format!(
            "failed to register title_sort (rc={rc})"
        )));
    }

    let rc = unsafe {
        sqlite3_create_function_v2(
            db,
            c"author_to_author_sort".as_ptr(),
            1,
            SQLITE_UTF8 | SQLITE_DETERMINISTIC,
            std::ptr::null_mut(),
            Some(sql_author_to_author_sort),
            None,
            None,
            None,
        )
    };
    if rc != SQLITE_OK {
        return Err(sea_orm::sqlx::Error::Protocol(format!(
            "failed to register author_to_author_sort (rc={rc})"
        )));
    }

    let rc = unsafe {
        sqlite3_create_function_v2(
            db,
            c"uuid4".as_ptr(),
            0,
            SQLITE_UTF8,
            std::ptr::null_mut(),
            Some(sql_uuid4),
            None,
            None,
            None,
        )
    };
    if rc != SQLITE_OK {
        return Err(sea_orm::sqlx::Error::Protocol(format!(
            "failed to register uuid4 (rc={rc})"
        )));
    }

    let rc = unsafe {
        sqlite3_create_function_v2(
            db,
            c"books_list_filter".as_ptr(),
            1,
            SQLITE_UTF8,
            std::ptr::null_mut(),
            Some(sql_books_list_filter),
            None,
            None,
            None,
        )
    };
    if rc != SQLITE_OK {
        return Err(sea_orm::sqlx::Error::Protocol(format!(
            "failed to register books_list_filter (rc={rc})"
        )));
    }

    let _ = std::ptr::null::<c_void>();
    Ok(())
}

unsafe fn arg_to_str(arg: *mut sqlite3_value) -> Option<String> {
    let ptr = unsafe { sqlite3_value_text(arg) };
    if ptr.is_null() {
        return None;
    }
    let cstr = unsafe { CStr::from_ptr(ptr as *const c_char) };
    Some(cstr.to_string_lossy().into_owned())
}

unsafe fn set_text_result(ctx: *mut sqlite3_context, value: &str) {
    let bytes = value.as_bytes();
    unsafe {
        sqlite3_result_text(
            ctx,
            bytes.as_ptr() as *const c_char,
            bytes.len() as c_int,
            SQLITE_TRANSIENT(),
        );
    }
}

unsafe extern "C" fn sql_title_sort(
    ctx: *mut sqlite3_context,
    argc: c_int,
    argv: *mut *mut sqlite3_value,
) {
    if argc < 1 {
        unsafe { sqlite3_result_null(ctx) };
        return;
    }
    let Some(input) = (unsafe { arg_to_str(*argv) }) else {
        unsafe { sqlite3_result_null(ctx) };
        return;
    };
    let sorted = title_sort(&input);
    unsafe { set_text_result(ctx, &sorted) };
}

unsafe extern "C" fn sql_author_to_author_sort(
    ctx: *mut sqlite3_context,
    argc: c_int,
    argv: *mut *mut sqlite3_value,
) {
    if argc < 1 {
        unsafe { sqlite3_result_null(ctx) };
        return;
    }
    let Some(input) = (unsafe { arg_to_str(*argv) }) else {
        unsafe { sqlite3_result_null(ctx) };
        return;
    };
    let sorted = author_to_author_sort(&input);
    unsafe { set_text_result(ctx, &sorted) };
}

unsafe extern "C" fn sql_uuid4(
    ctx: *mut sqlite3_context,
    _argc: c_int,
    _argv: *mut *mut sqlite3_value,
) {
    let id = Uuid::new_v4().to_string();
    unsafe { set_text_result(ctx, &id) };
}

unsafe extern "C" fn sql_books_list_filter(
    ctx: *mut sqlite3_context,
    _argc: c_int,
    _argv: *mut *mut sqlite3_value,
) {
    unsafe { sqlite3_result_int64(ctx, 1) };
}
