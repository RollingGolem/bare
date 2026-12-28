//! Batch SELECTs. Nothing is written until the complete answer and snapshot are checked.
#![no_std]
#![forbid(unsafe_code)]
#[macro_use] extern crate alloc;

use bare::{cli, ids, prelude::*, rt, sys};
mod db;
mod index;
mod like;
mod query;
mod schema;
mod sql;
mod value;

const MAX_BYTES: usize = 16 << 20;

fn absent(path: &[u8]) -> bool {
    sys::do_stat(path, false).is_none() && sys::errno() == sys::ENOENT
}

// The Unix shell looks up the account's home before trying $HOME.
fn batch() -> Option<()> {
    let uid = sys::getuid();
    if sys::isatty(1) != 0 || sys::geteuid() != uid || sys::getegid() != sys::getgid()
        || rt::getenv(b"SQLITE_DEBUG_BREAK").is_some() || !ids::local(false) { return None; }
    let mut users = ids::Names::default();
    let home = users.account(format!("+{uid}").as_bytes(), true)?.home;
    let config = rt::getenv(b"XDG_CONFIG_HOME");
    for base in [Some(home), rt::getenv(b"HOME")].into_iter().flatten() {
        if !base.starts_with(b"/") || !absent(&[base, b"/.sqliterc"].concat())
            || config.is_none() && !absent(&[base, b"/.config/sqlite3/sqliterc"].concat()) { return None; }
    }
    if let Some(dir) = config {
        if !dir.starts_with(b"/") || !absent(&[dir, b"/sqlite3/sqliterc"].concat()) { return None; }
    }
    Some(())
}

fn select(args: &[&[u8]]) -> Option<Vec<u8>> {
    let [_, name, text] = args else { return None };
    if text.starts_with(b"-") || [name, text].iter().any(|s| s.len() >= 4 && {
        let ext = &s[s.len()-4..];
        ext.eq_ignore_ascii_case(b".sql") || ext.eq_ignore_ascii_case(b".txt")
    }) { return None; }
    let words = sql::tokens(text)?;
    let mut sql = sql::Sql(&words);
    sql.require(b"select")?;
    batch()?;
    if *name == b":memory:" { return query::execute(None, sql); }
    let db = db::Database::open(name)?;
    let result = query::execute(Some(&db), sql)?;
    db.finish()?;
    Some(result)
}

pub fn main(args: &[&'static [u8]]) -> i32 {
    let Some(result) = select(args) else { cli::original(args) };
    // The shell's buffered stdout ignores delayed write errors.
    let _ = sys::write_all(1, &result);
    0
}
