use bare::prelude::*;
use crate::{db::{Database, ALL}, sql::{tokens, Sql}, value::{Collation, Value, ROWID}};

#[derive(Clone, Copy, PartialEq)]
pub enum Affinity { None, Text, Numeric, Real }
pub struct Column {
    pub name: Vec<u8>, pub affinity: Affinity, pub collate: Collation, pub width: usize,
    pub not_null: bool,
}
pub struct Index { pub root: u32, pub column: usize, pub collate: Collation, pub reverse: bool }
#[derive(Default)]
pub struct Table {
    pub root: u32, pub cols: Vec<Column>, pub key: Option<usize>, pub indexes: Vec<Index>, pub analyzed: bool,
}

fn collation(sql: &mut Sql) -> Option<Collation> {
    match sql.name()?.as_slice() {
        b"binary" => Some(Collation::Binary), b"nocase" => Some(Collation::NoCase),
        b"rtrim" => Some(Collation::RTrim), _ => None,
    }
}
fn descending(sql: &mut Sql) -> bool { !sql.take(b"asc") && sql.take(b"desc") }
fn conflict(sql: &mut Sql) -> Option<()> {
    if sql.take(b"on") {
        sql.require(b"conflict")?;
        if !sql.take(b"rollback") && !sql.take(b"abort") && !sql.take(b"fail")
            && !sql.take(b"ignore") && !sql.take(b"replace") { return None; }
    }
    Some(())
}

impl Column {
    fn parse(sql: &mut Sql) -> Option<(Self, bool)> {
        let name = sql.name()?;
        let mut kind = vec![];
        while !matches!(sql.0.first()?, &b"," | &b")" | &b"(") {
            let w = sql.0[0];
            if [b"primary".as_slice(), b"not", b"null", b"unique", b"default", b"collate", b"references",
                b"check", b"generated", b"as", b"constraint"].iter().any(|s| w.eq_ignore_ascii_case(s)) { break; }
            if !kind.is_empty() { kind.push(b' '); }
            kind.extend(sql.name()?);
        }
        let mut integer = kind == b"integer";
        let mut width = None;
        if sql.take(b"(") {
            if kind.is_empty() { return None; }
            integer = false;
            width = Some(usize::try_from(sql.integer()?).ok()?.min(1016));
            if sql.take(b",") { sql.integer()?; }
            sql.require(b")")?;
        }
        let has = |s: &[u8]| kind.windows(s.len()).any(|w| w == s);
        let affinity = if has(b"int") { Affinity::Numeric }
            else if has(b"char") || has(b"clob") || has(b"text") { Affinity::Text }
            else if kind.is_empty() || has(b"blob") { Affinity::None }
            else if has(b"real") || has(b"floa") || has(b"doub") { Affinity::Real }
            else { Affinity::Numeric };
        let width = if kind.is_empty() || matches!(affinity, Affinity::Numeric | Affinity::Real) { 1 }
            else if has(b"char") || has(b"blob") && width.is_some() { 1 + width.unwrap_or(0)/4 } else { 5 };
        Some((Self { name, affinity, collate: Collation::Binary, width, not_null: false }, integer))
    }
}

impl Table {
    pub fn find(&self, name: &[u8]) -> Option<usize> {
        if let Some(i) = self.cols.iter().position(|c| c.name == name) { return Some(self.number(i)); }
        (self.root != 0 && matches!(name, b"rowid"|b"_rowid_"|b"oid")).then_some(ROWID)
    }
    pub fn number(&self, i: usize) -> usize { if self.key == Some(i) { ROWID } else { i } }
    fn index(&self, sql: &mut Sql, root: u32) -> Option<Index> {
        sql.require(b"(")?;
        let name = sql.name()?;
        let column = self.cols.iter().position(|c| c.name == name)?;
        let collate = if sql.take(b"collate") { collation(sql)? } else { self.cols[column].collate };
        let reverse = descending(sql);
        sql.require(b")")?;
        Some(Index { root, column, collate, reverse })
    }
    fn parse(root: u32, name: &[u8], text: &[u8]) -> Option<Self> {
        let words = tokens(text)?;
        let mut sql = Sql(&words);
        sql.require(b"create")?;
        sql.require(b"table")?;
        if sql.name()? != name { return None; }
        sql.require(b"(")?;
        let mut table = Table { root, ..Table::default() };
        let mut integer = vec![];
        let mut primary = false;
        loop {
            if sql.take(b"constraint") { sql.name()?; }
            if sql.take(b"primary") {
                if primary { return None; }
                primary = true;
                sql.require(b"key")?;
                let index = table.index(&mut sql, 0)?;
                conflict(&mut sql)?;
                if integer[index.column] { table.key = Some(index.column); } else { table.indexes.push(index); }
            } else if sql.take(b"unique") {
                table.indexes.push(table.index(&mut sql, 0)?);
                conflict(&mut sql)?;
            } else {
                let (mut col, int) = Column::parse(&mut sql)?;
                if table.cols.iter().any(|c| c.name == col.name) || table.cols.len() >= 256 { return None; }
                let column = table.cols.len();
                let mut indexed = None;
                while !matches!(sql.0.first()?, &b"," | &b")") {
                    if sql.take(b"constraint") { sql.name()?; }
                    if sql.take(b"primary") {
                        if primary { return None; }
                        primary = true;
                        sql.require(b"key")?;
                        let reverse = descending(&mut sql);
                        conflict(&mut sql)?;
                        if int && !reverse { table.key = Some(column); sql.take(b"autoincrement"); }
                        else { indexed = Some(reverse); }
                    } else if sql.take(b"unique") { conflict(&mut sql)?; indexed = Some(false); }
                    else if sql.take(b"collate") { col.collate = collation(&mut sql)?; }
                    else if sql.take(b"default") {
                        if !sql.take(b"current_timestamp") && !sql.take(b"current_date") && !sql.take(b"current_time") {
                            sql.literal()?;
                        }
                    } else if sql.take(b"references") {
                        sql.name()?;
                        if sql.take(b"(") { sql.name()?; sql.require(b")")?; }
                    } else { col.not_null |= sql.take(b"not"); sql.require(b"null")?; conflict(&mut sql)?; }
                }
                if let Some(reverse) = indexed {
                    table.indexes.push(Index { root: 0, column, collate: col.collate, reverse });
                }
                table.cols.push(col);
                integer.push(int);
            }
            if !sql.take(b",") { break; }
        }
        sql.require(b")")?;
        sql.done()?;
        Some(table)
    }

    pub fn lookup(db: &Database, name: &[u8]) -> Option<Self> {
        let mut table = None;
        if matches!(name, b"sqlite_schema"|b"sqlite_master") {
            table = Some(Self::parse(1, b"sqlite_schema",
                b"CREATE TABLE sqlite_schema(type text,name text,tbl_name text,rootpage int,sql text)")?);
        }
        let mut analyzed = false;
        db.rows(1, ALL, &mut |row| {
            let (Value::Text(kind), Value::Text(object), Value::Text(owner), Value::Int(page)) =
                (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?) else { return None; };
            let root = u32::try_from(page).ok()?;
            if row.len() != 5 || root > db.pages || root == 1 { return None; }
            let ddl = row.get(4)?;
            if matches!(owner, b"sqlite_stat1" | b"sqlite_stat4") { analyzed = true; }
            if kind == b"table" {
                let Value::Text(stmt) = ddl else { return None };
                if object != owner || !stmt.starts_with(b"CREATE ") { return None; }
                if owner.eq_ignore_ascii_case(name) {
                    if root == 0 || table.is_some() { return None; }
                    table = Some(Self::parse(root, name, stmt)?);
                }
            } else if kind == b"index" {
                if root == 0 { return None; }
                if !owner.eq_ignore_ascii_case(name) { return Some(true); }
                let t = table.as_mut()?;
                if let Value::Text(stmt) = ddl {
                    let words = tokens(stmt)?;
                    let mut sql = Sql(&words);
                    sql.require(b"create")?;
                    sql.take(b"unique");
                    sql.require(b"index")?;
                    if !object.eq_ignore_ascii_case(&sql.name()?) { return None; }
                    sql.require(b"on")?;
                    if sql.name()? != name { return None; }
                    t.indexes.push(t.index(&mut sql, root)?);
                    sql.done()?;
                } else if ddl == Value::Null {
                    let (i, idx) = t.indexes.iter_mut().enumerate().find(|(_,i)| i.root == 0)?;
                    let auto = [b"sqlite_autoindex_", name, format!("_{}", i+1).as_bytes()].concat();
                    if !object.eq_ignore_ascii_case(&auto) { return None; }
                    idx.root = root;
                } else { return None; }
            } else if !matches!(kind, b"trigger"|b"view") || root != 0 { return None; }
            Some(true)
        })?;
        let mut t = table?;
        t.analyzed = analyzed;
        if t.indexes.iter().any(|i| i.root == 0) { return None; }
        Some(t)
    }
}
