use bare::prelude::*;
use crate::{
    db::{Bounds, Database, ALL}, schema::{Affinity, Table}, sql::Sql,
    value::{self, Collation, Literal, Row, Value, ROWID},
};
use core::cmp::Ordering;

struct Source { table: Table, name: Vec<u8> }
impl Source {
    fn qualified(&self, sql: &mut Sql) -> Option<()> {
        if sql.0.get(1) == Some(&b".".as_slice()) {
            if sql.name()? != self.name { return None; }
            sql.require(b".")?;
        }
        Some(())
    }
    fn column(&self, sql: &mut Sql) -> Option<usize> {
        self.qualified(sql)?;
        self.table.find(&sql.name()?)
    }
    fn field(&self, sql: &mut Sql) -> Option<Field> {
        let c = sql.0.first()?[0];
        if matches!(c, b'\''|b'-'|b'+'|b'0'..=b'9') || sql.0[0].eq_ignore_ascii_case(b"null") {
            return Some(Field::Constant(sql.literal()?));
        }
        Some(Field::Column(self.column(sql)?))
    }
}

enum Field { Column(usize), Constant(Literal) }
impl Field {
    fn value<'a>(&'a self, table: &Table, row: &Row<'a>) -> Option<Value<'a>> {
        match self {
            Self::Column(i) => get(table, row, *i),
            Self::Constant(v) => Some(v.value()),
        }
    }
}
fn get<'a>(t: &Table, row: &Row<'a>, i: usize) -> Option<Value<'a>> {
    let v = row.get(i)?;
    // A REAL may use the integer disk encoding. Its SQL type is still REAL.
    if i != ROWID && t.cols[i].affinity == Affinity::Real && matches!(v, Value::Int(_)) { return None; }
    Some(v)
}

#[derive(PartialEq, Clone, Copy)]
enum Op { Eq, Ne, Lt, Le, Gt, Ge, Is, IsNot, Like, Unlike }
struct Test { column: usize, op: Op, rhs: Literal, collate: Collation, escape: u8 }
enum Filter { Test(Test), Group(bool, Vec<Filter>) }

fn convert(v: Literal, aff: Affinity) -> Option<Literal> {
    match (aff, v) {
        (Affinity::Text, Literal::Int(n)) => Some(Literal::Text(value::decimal(n, &mut [0; 20]).to_vec())),
        (Affinity::Numeric | Affinity::Real, Literal::Text(s)) => {
            let raw = core::str::from_utf8(&s).ok()?.trim_ascii();
            if let Ok(i) = raw.parse::<i64>() { return Some(Literal::Int(i)); }
            if raw.as_bytes().first().is_some_and(|c| c.is_ascii_digit() || b"+-.".contains(c)) { return None; }
            Some(Literal::Text(s))
        }
        (_, v) => Some(v),
    }
}

impl Test {
    fn parse(sql: &mut Sql, src: &Source) -> Option<Self> {
        let column = src.column(sql)?;
        let (aff, collate) = if column == ROWID { (Affinity::Numeric, Collation::Binary) }
            else { let c = &src.table.cols[column]; (c.affinity, c.collate) };
        let op = if sql.take(b"is") { if sql.take(b"not") { Op::IsNot } else { Op::Is } }
            else if sql.take(b"not") { sql.require(b"like")?; Op::Unlike }
            else if sql.take(b"like") { Op::Like }
            else { match sql.pop()? {
                b"="|b"==" => Op::Eq, b"<>"|b"!=" => Op::Ne, b"<" => Op::Lt,
                b"<=" => Op::Le, b">" => Op::Gt, b">=" => Op::Ge, _ => return None,
            }};
        let mut rhs = sql.literal()?;
        let mut escape = 0;
        if matches!(op, Op::Like | Op::Unlike) {
            let Literal::Text(s) = &rhs else { return None };
            if s.len() > 1024 { return None; }
            if sql.take(b"escape") {
                let Literal::Text(e) = sql.literal()? else { return None };
                if e.len() != 1 || !e[0].is_ascii() { return None; }
                escape = e[0];
            }
        } else { rhs = convert(rhs, aff)?; }
        Some(Test { column, op, rhs, collate, escape })
    }
    fn matches(&self, value: Value) -> Option<bool> {
        let rhs = self.rhs.value();
        if value == Value::Null || rhs == Value::Null {
            return Some(match self.op { Op::Is => value == rhs, Op::IsNot => value != rhs, _ => false });
        }
        if matches!(self.op, Op::Like | Op::Unlike) {
            let Value::Text(pattern) = rhs else { return None };
            let mut buf = [0; 20];
            let data = match value {
                Value::Text(s) | Value::Blob(s) => value::text(s),
                Value::Int(i) => value::decimal(i, &mut buf),
                _ => return None,
            };
            return Some(like(data, pattern, self.escape)? ^ (self.op == Op::Unlike));
        }
        let cmp = self.collate.compare(value, rhs)?;
        Some(match self.op {
            Op::Eq | Op::Is => cmp == Ordering::Equal, Op::Ne | Op::IsNot => cmp != Ordering::Equal,
            Op::Lt => cmp == Ordering::Less, Op::Le => cmp != Ordering::Greater,
            Op::Gt => cmp == Ordering::Greater, Op::Ge => cmp != Ordering::Less,
            _ => return None,
        })
    }
}

fn like(s: &[u8], pattern: &[u8], escape: u8) -> Option<bool> {
    if !s.is_ascii() { core::str::from_utf8(s).ok()?; }
    fn next(s: &[u8], mut i: usize) -> usize {
        i += 1;
        while i < s.len() && s[i] & 0xc0 == 0x80 { i += 1; }
        i
    }
    let (mut i, mut j, mut retry) = (0, 0, None);
    while i < s.len() {
        if let Some(&c) = pattern.get(j) {
            if c == escape {
                j += 1;
                if pattern.get(j).is_some_and(|b| b.eq_ignore_ascii_case(&s[i])) { i += 1; j += 1; continue; }
            } else if c == b'%' {
                j += 1;
                if j == pattern.len() { return Some(true); }
                retry = Some((i,j));
                continue;
            } else if c == b'_' { i = next(s, i); j += 1; continue; }
            else if c.eq_ignore_ascii_case(&s[i]) { i += 1; j += 1; continue; }
        }
        let Some((k, p)) = retry else { return Some(false) };
        i = next(s, k);
        j = p;
        retry = Some((i, j));
    }
    Some(j == pattern.len() || escape != b'%' && pattern[j..].iter().all(|&b| b == b'%'))
}

impl Filter {
    fn parse(sql: &mut Sql, src: &Source, or: bool, depth: usize) -> Option<Self> {
        if depth > 24 { return None; }
        let mut list = vec![];
        loop {
            let f = if or { Self::parse(sql, src, false, depth)? }
                else if sql.take(b"(") {
                    let f = Self::parse(sql, src, true, depth+1)?;
                    sql.require(b")")?;
                    f
                } else { Self::Test(Test::parse(sql, src)?) };
            let last = !sql.take(if or { b"or" } else { b"and" });
            if last && list.is_empty() { return Some(f); }
            list.push(f);
            if last { return Some(Self::Group(or, list)); }
        }
    }
    fn matches(&self, t: &Table, row: &Row) -> Option<bool> {
        match self {
            Self::Test(test) => test.matches(get(t, row, test.column)?),
            Self::Group(or, list) => {
                for f in list {
                    if f.matches(t, row)? == *or { return Some(*or); }
                }
                Some(!or)
            }
        }
    }
    fn bounds(&self, range: &mut Bounds) {
        match self {
            Self::Group(false, list) => for f in list { f.bounds(range); },
            Self::Test(Test { column: ROWID, op, rhs: Literal::Int(n), .. }) => {
                if matches!(op, Op::Eq | Op::Is | Op::Gt | Op::Ge) { range.lo = range.lo.max(n.saturating_add((*op == Op::Gt) as i64)); }
                if matches!(op, Op::Eq | Op::Is | Op::Lt | Op::Le) { range.hi = range.hi.min(n.saturating_sub((*op == Op::Lt) as i64)); }
            }
            _ => (),
        }
    }
}

struct Select {
    fields: Vec<Field>, count: bool, filter: Option<Filter>, order: Option<bool>, limit: usize, offset: usize,
}
impl Select {
    fn parse(mut sql: Sql, src: &Source, mut tail: Sql) -> Option<Self> {
        sql.take(b"all");
        let mut fields = vec![];
        let count = sql.0.get(1) == Some(&b"(".as_slice()) && sql.take(b"count");
        if count {
            sql.require(b"(")?;
            if !sql.take(b"*") { fields.push(src.field(&mut sql)?); }
            sql.require(b")")?;
            if sql.take(b"as") { sql.name()?; }
        } else {
            loop {
                let mut star = sql;
                src.qualified(&mut star)?;
                if star.take(b"*") {
                    if src.table.cols.is_empty() { return None; }
                    fields.extend((0..src.table.cols.len()).map(|i| Field::Column(src.table.number(i))));
                    sql = star;
                } else {
                    fields.push(src.field(&mut sql)?);
                    if sql.take(b"as") { sql.name()?; }
                }
                if fields.len() > 256 { return None; }
                if !sql.take(b",") { break; }
            }
        }
        sql.done()?;
        let filter = if tail.take(b"where") { Some(Filter::parse(&mut tail, src, true, 0)?) } else { None };
        let order = if tail.take(b"order") {
            tail.require(b"by")?;
            if src.column(&mut tail)? != ROWID { return None; }
            Some(!tail.take(b"asc") && tail.take(b"desc"))
        } else { None };
        let (mut limit, mut offset) = (usize::MAX, 0);
        if tail.take(b"limit") {
            let mut n = tail.integer()?;
            if tail.take(b"offset") { offset = tail.integer()?.max(0) as usize; }
            else if tail.take(b",") { offset = n.max(0) as usize; n = tail.integer()?; }
            if n >= 0 { limit = n as usize; }
        }
        tail.take(b";");
        tail.done()?;
        Some(Self { fields, count, filter, order, limit, offset })
    }
    fn run(&self, db: Option<&Database>, table: &Table) -> Option<Vec<u8>> {
        let mut out = vec![];
        let (mut offset, mut limit, mut n) = (self.offset, self.limit, 0);
        if limit == 0 || self.count && offset > 0 { return Some(out); }
        let mut bounds = ALL;
        bounds.reverse = self.order == Some(true);
        if let Some(f) = &self.filter { f.bounds(&mut bounds); }
        if !table.indexes.is_empty() && self.order.is_none() && !self.count && bounds.lo < bounds.hi { return None; }

        let mut fields = Vec::with_capacity(table.cols.len());
        let mut visit = |id, data: &[u8]| {
            let row = Row::read(id, data, &mut fields)?;
            if row.len() != table.cols.len() || table.key.is_some_and(|i| row.get(i) != Some(Value::Null)) { return None; }
            if let Some(f) = &self.filter {
                if !f.matches(table, &row)? { return Some(true); }
            }
            if self.count {
                if self.fields.is_empty() || self.fields[0].value(table, &row)? != Value::Null { n += 1; }
                return Some(true);
            }
            if offset != 0 { offset -= 1; return Some(true); }
            for (i, field) in self.fields.iter().enumerate() {
                if i != 0 { out.push(b'|'); }
                value::print(field.value(table, &row)?, &mut out)?;
            }
            out.push(b'\n');
            if out.len() > 16 << 20 { return None; }
            limit -= 1;
            Some(limit != 0)
        };
        if table.root == 0 { visit(0, &[1])?; }
        else if self.count && self.fields.is_empty() && self.filter.is_none() {
            let width = table.cols.iter().map(|c| c.width).sum::<usize>() + table.key.is_none() as usize;
            let small = table.indexes.iter().min_by_key(|idx| table.cols[idx.column].width)
                .filter(|idx| table.cols[idx.column].width + 1 < width);
            n = db?.count(small.map_or(table.root, |idx| idx.root), small.is_some())?;
        } else { db?.rows(table.root, bounds, &mut visit)?; }
        if self.count { value::print(Value::Int(n), &mut out)?; out.push(b'\n'); }
        Some(out)
    }
}

pub fn execute(db: Option<&Database>, sql: Sql) -> Option<Vec<u8>> {
    let end = sql.0.iter().position(|w| w.eq_ignore_ascii_case(b"from") || w.eq_ignore_ascii_case(b"limit") || *w == b";")
        .unwrap_or(sql.0.len());
    let mut tail = Sql(&sql.0[end..]);
    let src = if tail.take(b"from") {
        let mut name = tail.name()?;
        if name == b"main" && tail.take(b".") { name = tail.name()?; }
        let table = Table::lookup(db?, &name)?;
        if tail.take(b"as") { name = tail.name()?; }
        Source { table, name }
    } else { Source { table: Table::default(), name: vec![] } };
    Select::parse(Sql(&sql.0[..end]), &src, tail)?.run(db, &src.table)
}
