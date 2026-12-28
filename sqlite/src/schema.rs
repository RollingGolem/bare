use alloc::collections::BTreeMap;
use bare::prelude::*;
use crate::{db::{Database, ALL}, sql::{tokens, Sql}, value::{Collation, Value, ROWID}};

#[derive(Clone, Copy, PartialEq)]
pub enum Affinity { None, Text, Numeric, Real }
pub struct Column {
    pub name: Vec<u8>, pub affinity: Affinity, pub collate: Collation, pub width: usize,
    pub not_null: bool,
}
pub struct Index { pub root: u32, pub column: usize, pub collate: Collation, pub reverse: bool, pub multiple: bool }
#[derive(Default)]
pub struct Table {
    pub root: u32, pub cols: Vec<Column>, pub key: Option<usize>, pub indexes: Vec<Index>, pub analyzed: bool,
}

pub fn collation(sql: &mut Sql) -> Option<Collation> {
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
    fn parse(sql: &mut Sql, strict: bool) -> Option<(Self, bool)> {
        let name = sql.schema_name()?;
        let mut kind = vec![];
        while !matches!(sql.0.first()?, &b"," | &b")" | &b"(") {
            let w = sql.0[0];
            if [b"primary".as_slice(), b"not", b"null", b"unique", b"default", b"collate", b"references",
                b"check", b"generated", b"as", b"constraint"].iter().any(|s| w.eq_ignore_ascii_case(s)) { break; }
            if !kind.is_empty() { kind.push(b' '); }
            kind.extend(sql.schema_name()?);
        }
        let mut integer = kind == b"integer";
        let mut width = None;
        if strict && !matches!(kind.as_slice(), b"integer"|b"int"|b"any"|b"text"|b"blob"|b"real") { return None; }
        if sql.take(b"(") {
            if strict || kind.is_empty() { return None; }
            integer = false;
            width = Some(usize::try_from(sql.integer()?).ok()?.min(1016));
            if sql.take(b",") { sql.integer()?; }
            sql.require(b")")?;
        }
        let has = |s: &[u8]| kind.windows(s.len()).any(|w| w == s);
        let affinity = if strict && kind == b"any" { Affinity::None }
            else if has(b"int") { Affinity::Numeric }
            else if has(b"char") || has(b"clob") || has(b"text") { Affinity::Text }
            else if kind.is_empty() || has(b"blob") { Affinity::None }
            else if has(b"real") || has(b"floa") || has(b"doub") { Affinity::Real }
            else { Affinity::Numeric };
        let width = if kind.is_empty() || kind == b"any" || matches!(affinity, Affinity::Numeric | Affinity::Real) { 1 }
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
        let mut first: Option<Index> = None;
        loop {
            let name = sql.schema_name()?;
            let column = self.cols.iter().position(|c| c.name == name)?;
            let collate = if sql.take(b"collate") { collation(sql)? } else { self.cols[column].collate };
            let reverse = descending(sql);
            if let Some(i) = &mut first { i.multiple = true; }
            else { first = Some(Index { root, column, collate, reverse, multiple: false }); }
            if !sql.take(b",") { break; }
        }
        sql.require(b")")?;
        first
    }
    fn parse(root: u32, name: &[u8], text: &[u8]) -> Option<Self> {
        let words = tokens(text)?;
        let strict = words.last()?.eq_ignore_ascii_case(b"strict");
        let mut sql = Sql(&words);
        sql.require(b"create")?;
        sql.require(b"table")?;
        if sql.schema_name()? != name { return None; }
        sql.require(b"(")?;
        let mut table = Table { root, ..Table::default() };
        let mut integer = vec![];
        let mut primary = false;
        loop {
            if sql.take(b"constraint") { sql.schema_name()?; }
            if sql.take(b"primary") {
                if primary { return None; }
                primary = true;
                sql.require(b"key")?;
                let index = table.index(&mut sql, 0)?;
                conflict(&mut sql)?;
                table.cols[index.column].not_null |= strict;
                if !index.multiple && integer[index.column] { table.key = Some(index.column); } else { table.indexes.push(index); }
            } else if sql.take(b"unique") {
                table.indexes.push(table.index(&mut sql, 0)?);
                conflict(&mut sql)?;
            } else {
                let (mut col, int) = Column::parse(&mut sql, strict)?;
                if table.cols.iter().any(|c| c.name == col.name) || table.cols.len() >= 256 { return None; }
                let column = table.cols.len();
                let mut indexed = None;
                while !matches!(sql.0.first()?, &b"," | &b")") {
                    if sql.take(b"constraint") { sql.schema_name()?; }
                    if sql.take(b"primary") {
                        if primary { return None; }
                        primary = true;
                        col.not_null |= strict;
                        sql.require(b"key")?;
                        let reverse = descending(&mut sql);
                        conflict(&mut sql)?;
                        if int && !reverse { table.key = Some(column); sql.take(b"autoincrement"); }
                        else { indexed = Some(reverse); }
                    } else if sql.take(b"unique") { conflict(&mut sql)?; indexed = Some(false); }
                    else if sql.take(b"collate") { col.collate = collation(&mut sql)?; }
                    else if sql.take(b"default") {
                        let group = sql.take(b"(");
                        if !sql.take(b"current_timestamp") && !sql.take(b"current_date") && !sql.take(b"current_time")
                            && !sql.take(b"true") && !sql.take(b"false") {
                            sql.literal()?;
                        }
                        if group { sql.require(b")")?; }
                    } else if sql.take(b"references") {
                        sql.schema_name()?;
                        if sql.take(b"(") { sql.schema_name()?; sql.require(b")")?; }
                    } else { col.not_null |= sql.take(b"not"); sql.require(b"null")?; conflict(&mut sql)?; }
                }
                if let Some(reverse) = indexed {
                    table.indexes.push(Index { root: 0, column, collate: col.collate, reverse, multiple: false });
                }
                table.cols.push(col);
                integer.push(int);
            }
            if !sql.take(b",") { break; }
        }
        sql.require(b")")?;
        if strict { sql.require(b"strict")?; }
        sql.done()?;
        Some(table)
    }

    fn add_index(&mut self, root: u32, name: &[u8], owner: &[u8], ddl: Value) -> Option<()> {
        if let Value::Text(stmt) = ddl {
            let words = tokens(stmt)?;
            let mut sql = Sql(&words);
            sql.require(b"create")?;
            sql.take(b"unique");
            sql.require(b"index")?;
            if sql.schema_name()? != name { return None; }
            sql.require(b"on")?;
            if sql.schema_name()? != owner { return None; }
            self.indexes.push(self.index(&mut sql, root)?);
            sql.done()?;
        } else if ddl == Value::Null {
            let (i, idx) = self.indexes.iter_mut().enumerate().find(|(_,i)| i.root == 0)?;
            let auto = [b"sqlite_autoindex_", owner, format!("_{}", i+1).as_bytes()].concat();
            if name != auto { return None; }
            idx.root = root;
        } else { return None; }
        Some(())
    }

    // SQLite loads the complete schema, including objects outside the query.
    pub fn lookup(db: &Database, name: Option<&[u8]>) -> Option<Self> {
        let mut objects = BTreeMap::<Vec<u8>, Option<Table>>::new();
        let mut roots = vec![];
        let mut size = 0;
        db.rows(1, ALL, &mut |row| {
            let (Value::Text(kind), Value::Text(object), Value::Text(owner), Value::Int(page)) =
                (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?) else { return None; };
            let root = u32::try_from(page).ok()?;
            if row.len() != 5 || root > db.pages || root < 2 || roots.len() >= 4096 { return None; }
            roots.push(root);
            let ddl = row.get(4)?;
            size += object.len() + owner.len() + if let Value::Text(stmt) = ddl { stmt.len() } else { 0 };
            if size > 2 << 20 { return None; }
            let key = object.to_ascii_lowercase();
            let table = match kind {
                b"table" if object == owner => {
                    let Value::Text(stmt) = ddl else { return None };
                    Some(Self::parse(root, &key, stmt)?)
                }
                b"index" => {
                    let owner = owner.to_ascii_lowercase();
                    objects.get_mut(&owner)?.as_mut()?.add_index(root, &key, &owner, ddl)?;
                    None
                }
                _ => return None,
            };
            if objects.insert(key, table).is_some() { return None; }
            Some(true)
        })?;
        roots.sort_unstable();
        if roots.windows(2).any(|p| p[0] == p[1]) ||
            objects.values().flatten().any(|t| t.indexes.iter().any(|i| i.root == 0)) { return None; }
        let Some(name) = name else { return Some(Self::default()) };
        if matches!(name, b"sqlite_schema"|b"sqlite_master") {
            return Self::parse(1, b"sqlite_schema",
                b"CREATE TABLE sqlite_schema(type text,name text,tbl_name text,rootpage int,sql text)");
        }
        let mut t = objects.remove(name)??;
        t.analyzed = objects.contains_key(b"sqlite_stat1".as_slice());
        Some(t)
    }
}
