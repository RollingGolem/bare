use bare::prelude::*;
use crate::{
    db::{Bounds, Database, Lookup, Visitor, ALL}, index::Range, like::Pattern, schema::{collation, Affinity, Index, Table}, sql::Sql,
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
#[inline(always)]
fn get<'a>(t: &Table, row: &Row<'a>, i: usize) -> Option<Value<'a>> {
    let v = row.get(i)?;
    // A REAL may use the integer disk encoding. Its SQL type is still REAL.
    if i != ROWID && t.cols[i].affinity == Affinity::Real && matches!(v, Value::Int(_)) { return None; }
    Some(v)
}

#[derive(PartialEq, Clone, Copy)]
enum Op { Eq, Ne, Lt, Le, Gt, Ge, Is, IsNot, Like, NotLike }
struct Test { column: usize, op: Op, rhs: Literal, collate: Collation, explicit: bool, pattern: Pattern }
enum Filter {
    Test(Test), Group(bool, Vec<Filter>),
    Set { column: usize, collate: Collation, values: Vec<Literal> },
}

fn convert(v: Literal, aff: Affinity) -> Option<Literal> {
    match (aff, v) {
        (Affinity::Text, Literal::Int(n)) => Some(Literal::Text(value::decimal(n, &mut [0; 20]).to_vec())),
        (Affinity::Numeric | Affinity::Real, Literal::Text(s)) => {
            let raw = core::str::from_utf8(&s).ok()?.trim_matches(|c| matches!(c, ' ' | '\t'..='\r'));
            if let Ok(i) = raw.parse::<i64>() { return Some(Literal::Int(i)); }
            if raw.as_bytes().first().is_some_and(|c| c.is_ascii_digit() || b"+-.".contains(c)) { return None; }
            Some(Literal::Text(s))
        }
        (_, v) => Some(v),
    }
}

impl Test {
    fn range(&self) -> Option<Range<'_>> {
        let value = self.rhs.value();
        let mut range = Range::default();
        match self.op {
            Op::Eq | Op::Is => return Some(Range::point(value)),
            Op::Gt | Op::Ge => range.low = Some((value, self.op == Op::Ge)),
            Op::Lt | Op::Le => range.high = Some((value, self.op == Op::Le)),
            Op::IsNot if value == Value::Null => range.low = Some((value, false)),
            _ => return None,
        }
        Some(range)
    }
    fn prefix(&self, idx: &Index) -> bool {
        self.column == idx.column && self.op == Op::Like && idx.collate == Collation::NoCase
            && matches!(&self.rhs, Literal::Text(s) if !s.is_empty() && (!b"%_".contains(&s[0]) || matches!(self.pattern, Pattern::Wild(e) if e == s[0])))
    }
    fn usable(&self, idx: &Index) -> bool {
        self.column == idx.column && self.collate == idx.collate && self.range().is_some()
    }
    fn parse(sql: &mut Sql, src: &Source) -> Option<Filter> {
        let column = src.column(sql)?;
        let (aff, mut collate) = if column == ROWID { (Affinity::Numeric, Collation::Binary) }
            else { let c = &src.table.cols[column]; (c.affinity, c.collate) };
        let mut explicit = sql.take(b"collate");
        if explicit { collate = collation(sql)?; }
        if sql.take(b"in") {
            sql.require(b"(")?;
            let mut values = vec![];
            loop {
                values.push(convert(sql.literal()?, aff)?);
                if !sql.take(b",") { break; }
            }
            sql.require(b")")?;
            return Some(Filter::set(column, collate, values));
        }
        let op = if sql.take(b"is") { if sql.take(b"not") { Op::IsNot } else { Op::Is } }
            else if sql.take(b"not") { sql.require(b"like")?; Op::NotLike }
            else if sql.take(b"like") { Op::Like }
            else { match sql.pop()? {
                b"="|b"==" => Op::Eq, b"<>"|b"!=" => Op::Ne, b"<" => Op::Lt,
                b"<=" => Op::Le, b">" => Op::Gt, b">=" => Op::Ge, _ => return None,
            }};
        let mut rhs = sql.literal()?;
        if sql.take(b"collate") {
            let right = collation(sql)?;
            if !explicit { collate = right; }
            explicit = true;
        }
        let mut pattern = Pattern::Exact;
        if matches!(op, Op::Like | Op::NotLike) {
            let Literal::Text(s) = &rhs else { return None };
            if s.len() > 1024 { return None; }
            let mut escape = 0;
            if sql.take(b"escape") {
                let Literal::Text(e) = sql.literal()? else { return None };
                if e.len() != 1 || !e[0].is_ascii() { return None; }
                escape = e[0];
            }
            pattern = Pattern::new(s, escape);
        } else { rhs = convert(rhs, aff)?; }
        Some(Filter::Test(Test { column, op, rhs, collate, explicit, pattern }))
    }
    fn matches(&self, value: Value) -> Option<bool> {
        let rhs = self.rhs.value();
        if value == Value::Null || rhs == Value::Null {
            return Some(match self.op { Op::Is => value == rhs, Op::IsNot => value != rhs, _ => false });
        }
        if matches!(self.op, Op::Like | Op::NotLike) {
            let Value::Text(pattern) = rhs else { return None };
            let mut buf = [0; 20];
            let data = match value {
                Value::Text(s) | Value::Blob(s) => s,
                Value::Int(i) => value::decimal(i, &mut buf),
                _ => return None,
            };
            return Some(self.pattern.matches(data, pattern)? ^ (self.op == Op::NotLike));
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

impl Filter {
    fn set(column: usize, collate: Collation, mut values: Vec<Literal>) -> Self {
        // NULL never makes an IN or equality term true in a WHERE clause.
        values.retain(|v| !matches!(v, Literal::Null));
        let cmp = |a: &Literal, b: &Literal| collate.compare(a.value(), b.value()).unwrap_or(Ordering::Equal);
        values.sort_unstable_by(cmp);
        values.dedup_by(|a, b| cmp(a, b).is_eq());
        Self::Set { column, collate, values }
    }
    fn group(or: bool, list: Vec<Self>) -> Self {
        // Equalities on one column use SQLite's IN-list ordering.
        if let Some(Self::Test(Test { column, collate, .. })) = list.first() {
            if or && list.iter().all(|f| matches!(f, Self::Test(t) if !t.explicit && t.op == Op::Eq && t.column == *column && t.collate == *collate)) {
                return Self::set(*column, *collate, list.into_iter().filter_map(|f|
                    if let Self::Test(t) = f { Some(t.rhs) } else { None }).collect());
            }
        }
        Self::Group(or, list)
    }
    fn covered(&self, col: usize) -> bool {
        match self {
            Self::Test(t) => t.column == col || t.column == ROWID,
            Self::Group(_, list) => list.iter().all(|f| f.covered(col)),
            Self::Set { column, .. } => *column == col || *column == ROWID,
        }
    }
    fn searchable(&self, t: &Table) -> bool {
        match self {
            Self::Test(test) => test.column == ROWID && (test.range().is_some() || test.op == Op::Like)
                || t.indexes.iter().any(|i| test.usable(i) || test.prefix(i)),
            Self::Group(true, list) => list.iter().all(|f| f.searchable(t)),
            Self::Group(false, list) => list.iter().any(|f| f.searchable(t)),
            Self::Set { column, collate, .. } => *column == ROWID ||
                t.indexes.iter().any(|i| i.column == *column && i.collate == *collate),
        }
    }
    // Only conjuncts constrain every returned row. Multi-index OR can emit
    // rows in branch order, unlike a scan of either individual tree.
    fn conjuncts<'a>(&'a self, table: &Table, terms: &mut Vec<&'a Test>) -> bool {
        match self {
            Self::Test(t) => { terms.push(t); true }
            Self::Group(false, list) => list.iter().all(|f| f.conjuncts(table, terms)),
            Self::Group(true, _) | Self::Set { .. } => !self.searchable(table),
        }
    }
    fn parse(sql: &mut Sql, src: &Source, or: bool, depth: usize) -> Option<Self> {
        if depth > 24 { return None; }
        let mut list = vec![];
        loop {
            let f = if or { Self::parse(sql, src, false, depth)? }
                else if sql.take(b"(") {
                    let f = Self::parse(sql, src, true, depth+1)?;
                    sql.require(b")")?;
                    f
                } else { Test::parse(sql, src)? };
            let last = !sql.take(if or { b"or" } else { b"and" });
            if last && list.is_empty() { return Some(f); }
            list.push(f);
            if last { return Some(Self::group(or, list)); }
        }
    }
    fn matches(&self, t: &Table, row: &Row) -> Option<bool> {
        match self {
            Self::Test(test) => test.matches(get(t, row, test.column)?),
            Self::Set { column, collate, values } => {
                let v = get(t, row, *column)?;
                let (mut lo, mut hi) = (0, values.len());
                while lo < hi {
                    let mid = (lo+hi)/2;
                    match collate.compare(v, values[mid].value())? {
                        Ordering::Less => hi = mid, Ordering::Greater => lo = mid+1,
                        Ordering::Equal => return Some(true),
                    }
                }
                Some(false)
            }
            Self::Group(or, list) => {
                for f in list {
                    if f.matches(t, row)? == *or { return Some(*or); }
                }
                Some(!or)
            }
        }
    }
    fn bounds(&self, range: &mut Bounds) -> bool {
        match self {
            Self::Group(false, list) => {
                let mut used = false;
                for f in list { used |= f.bounds(range); }
                used
            }
            Self::Test(Test { column: ROWID, op, rhs: Literal::Int(n), .. }) => {
                if matches!(op, Op::Eq | Op::Is | Op::Gt | Op::Ge) { range.lo = range.lo.max(n.saturating_add((*op == Op::Gt) as i64)); }
                if matches!(op, Op::Eq | Op::Is | Op::Lt | Op::Le) { range.hi = range.hi.min(n.saturating_sub((*op == Op::Lt) as i64)); }
                matches!(op, Op::Eq | Op::Is | Op::Gt | Op::Ge | Op::Lt | Op::Le)
            }
            Self::Test(t) if t.column == ROWID => matches!(t.op, Op::Eq | Op::Is | Op::Gt | Op::Ge | Op::Lt | Op::Le),
            _ => false,
        }
    }
}

struct Select {
    fields: Vec<Field>, count: bool, filter: Option<Filter>, order: Option<bool>, limit: usize, offset: usize,
}

// The planner compares estimated row widths at four significant bits.
fn width(n: usize) -> usize {
    let shift = n.ilog2().saturating_sub(3);
    n >> shift << shift
}
impl Table {
    fn width(&self) -> usize { width(self.cols.iter().map(|c| c.width).sum::<usize>() + self.key.is_none() as usize) }
    fn index_width(&self, idx: &Index) -> usize { width(self.cols[idx.column].width + 1) }
}

enum Plan<'a> {
    Table,
    Index(&'a Index, Range<'a>),
    Keys(Option<&'a Index>, &'a [Literal]),
}
impl Select {
    fn covering(&self, col: usize) -> bool {
        self.filter.as_ref().is_none_or(|f| f.covered(col))
            && self.fields.iter().all(|f| !matches!(f, Field::Column(i) if *i != col && *i != ROWID))
    }
    fn plan<'a>(&'a self, t: &'a Table, bounds: &mut Bounds) -> Option<Plan<'a>> {
        let rowid = self.filter.as_ref().is_some_and(|f| f.bounds(bounds));
        if bounds.lo >= bounds.hi { return Some(Plan::Table); }
        let mut terms = vec![];
        let implicit_order = !self.count && self.order.is_none();
        if let Some(Filter::Set { column: ROWID, values, .. }) = &self.filter {
            return Some(Plan::Keys(None, values));
        }
        if implicit_order && t.indexes.iter().any(|idx| idx.multiple) { return None; }
        if let Some(Filter::Set { column, collate, values }) = &self.filter {
            if self.order.is_none() && !t.analyzed {
                let mut indexes = t.indexes.iter().filter(|i| !i.multiple && i.column == *column && i.collate == *collate);
                if let Some(idx) = indexes.next() {
                    if implicit_order && indexes.next().is_some() { return None; }
                    return Some(Plan::Keys(Some(idx), values));
                }
            }
        }
        if let Some(f) = &self.filter {
            if !f.conjuncts(t, &mut terms) && implicit_order { return None; }
        }
        let mut scan = None;
        let mut search: Option<(&Index, Range)> = None;
        let mut uncertain = false;
        let total = t.width();
        for index in &t.indexes {
            if index.multiple { continue; }
            let covers = self.covering(index.column);
            for test in &terms {
                let range = if test.usable(index) {
                    if test.op == Op::IsNot && (!covers || t.cols[test.column].not_null) { continue; }
                    if matches!(test.op, Op::Eq | Op::Is) { return Some(Plan::Index(index, test.range()?)); }
                    test.range()?
                } else if test.prefix(index) {
                    let Literal::Text(s) = &test.rhs else { return None };
                    let prefix = s.split(|c| b"%_".contains(c)).next()?;
                    if t.cols[test.column].affinity != Affinity::Text || !prefix.is_ascii()
                        || matches!(test.pattern, Pattern::Wild(1..)) { uncertain = true; continue; }
                    Range { prefix: Some(prefix), ..Range::default() }
                } else { continue; };
                if let Some((other, prev)) = &mut search {
                    if other.root != index.root { uncertain = true; continue; }
                    if prev.prefix.is_none() && range.prefix.is_none() {
                        prev.low = prev.low.or(range.low);
                        prev.high = prev.high.or(range.high);
                    }
                } else { search = Some((index, range)); }
            }
            if covers && t.index_width(index) < total {
                if scan.is_some() { uncertain = true; }
                scan = Some((index, Range::default()));
            }
        }
        if self.order.is_some() { return Some(Plan::Table); }
        if implicit_order && (uncertain || rowid && search.is_some() || t.analyzed && (search.is_some() || scan.is_some())) { return None; }
        if rowid { return Some(Plan::Table); }
        Some(search.or(scan).map_or(Plan::Table, |(i, r)| Plan::Index(i, r)))
    }
    fn scan(&self, db: &Database, table: &Table, visit: &mut Visitor) -> Option<()> {
        let mut bounds = Bounds { reverse: self.order == Some(true), ..ALL };
        let plan = self.plan(table, &mut bounds)?;
        let mut lookup = Lookup::default();
        let mut indexed = |idx: &Index, range: Range, visit: &mut Visitor| {
            if self.covering(idx.column) { idx.rows(db, range, bounds.reverse, visit) }
            else { idx.rows(db, range, bounds.reverse, &mut |row| lookup.seek(db, table.root, row.id, visit)) }
        };
        match plan {
            Plan::Table => { db.rows(table.root, bounds, visit)?; }
            Plan::Index(idx, range) => { indexed(idx, range, visit)?; }
            Plan::Keys(index, keys) => {
                let reverse = index.map_or(bounds.reverse, |i| i.reverse);
                for step in 0..keys.len() {
                    let key = keys[if reverse { keys.len()-1-step } else { step }].value();
                    if let Some(idx) = index {
                        if !indexed(idx, Range::point(key), visit)? { break; }
                    } else if let Value::Int(id) = key {
                        if !db.rows(table.root, Bounds { lo: id, hi: id, ..ALL }, visit)? { break; }
                    }
                }
            }
        }
        Some(())
    }
    fn parse(mut sql: Sql, src: &Source, mut tail: Sql) -> Option<Self> {
        sql.take(b"all");
        let mut fields = vec![];
        let mut shadows_key = false;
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
                    if sql.take(b"as") { shadows_key |= src.table.find(&sql.name()?) == Some(ROWID); }
                }
                if fields.len() > 256 { return None; }
                if !sql.take(b",") { break; }
            }
        }
        sql.done()?;
        let filter = if tail.take(b"where") { Some(Filter::parse(&mut tail, src, true, 0)?) } else { None };
        let order = if tail.take(b"order") {
            tail.require(b"by")?;
            if shadows_key || src.column(&mut tail)? != ROWID { return None; }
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
        let mut visit = |row: &Row| {
            if !row.fits(table.cols.len(), table.key) { return None; }
            if let Some(f) = &self.filter {
                if !f.matches(table, row)? { return Some(true); }
            }
            if self.count {
                if self.fields.is_empty() || self.fields[0].value(table, row)? != Value::Null { n += 1; }
                return Some(true);
            }
            if offset != 0 { offset -= 1; return Some(true); }
            for (i, field) in self.fields.iter().enumerate() {
                if i != 0 { out.push(b'|'); }
                value::print(field.value(table, row)?, &mut out)?;
            }
            out.push(b'\n');
            if out.len() > crate::MAX_BYTES { return None; }
            limit -= 1;
            Some(limit != 0)
        };
        if table.root == 0 { visit(&Row::read(0, &[1], &mut vec![])?)?; }
        else if self.count && self.fields.is_empty() && self.filter.is_none() {
            let small = table.indexes.iter().filter(|idx| !idx.multiple).min_by_key(|idx| table.index_width(idx))
                .filter(|idx| table.index_width(idx) < table.width());
            n = db?.count(small.map_or(table.root, |idx| idx.root), small.is_some())?;
        } else { self.scan(db?, table, &mut visit)?; }
        if self.count { value::print(Value::Int(n), &mut out)?; out.push(b'\n'); }
        Some(out)
    }
}

pub fn execute(db: Option<&Database>, sql: Sql) -> Option<Vec<u8>> {
    if sql.0.len() > 2048 { return None; }
    let end = sql.0.iter().position(|w| w.eq_ignore_ascii_case(b"from") || w.eq_ignore_ascii_case(b"limit") || *w == b";")
        .unwrap_or(sql.0.len());
    let mut tail = Sql(&sql.0[end..]);
    let src = if tail.take(b"from") {
        let mut name = tail.name()?;
        if name == b"main" && tail.take(b".") { name = tail.name()?; }
        let table = Table::lookup(db?, Some(&name))?;
        if tail.take(b"as") { name = tail.name()?; }
        Source { table, name }
    } else {
        let table = if let Some(db) = db { Table::lookup(db, None)? } else { Table::default() };
        Source { table, name: vec![] }
    };
    Select::parse(Sql(&sql.0[..end]), &src, tail)?.run(db, &src.table)
}
