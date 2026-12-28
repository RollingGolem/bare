//! A rowid-table index stores (key, rowid) records in both branches and leaves.
use bare::prelude::*;
use core::cmp::Ordering;
use crate::{
    db::{Database, Page, Visitor}, schema::Index,
    value::{varint, Field, Row, Value},
};

#[derive(Default)]
pub struct Range<'a> {
    pub low: Option<(Value<'a>, bool)>, pub high: Option<(Value<'a>, bool)>,
    pub prefix: Option<&'a [u8]>,
}
impl<'a> Range<'a> {
    pub fn point(value: Value<'a>) -> Self {
        Self { low: Some((value, true)), high: Some((value, true)), prefix: None }
    }
    fn compare(&self, index: &Index, value: Value) -> Option<Ordering> {
        if let Some((min, included)) = self.low {
            let order = index.collate.compare(value, min)?;
            if order.is_lt() || !included && order.is_eq() { return Some(Ordering::Less); }
        }
        if let Some((max, included)) = self.high {
            let order = index.collate.compare(value, max)?;
            if order.is_gt() || !included && order.is_eq() { return Some(Ordering::Greater); }
        }
        Some(Ordering::Equal)
    }
}

struct Scan<'a> {
    db: &'a Database<'a>, index: &'a Index, range: Range<'a>, backwards: bool,
    remaining: u32, scratch: Vec<u8>, fields: Vec<Field>, stopped: bool,
}

impl Index {
    pub fn rows(&self, db: &Database, range: Range, backwards: bool, visit: &mut Visitor) -> Option<bool> {
        // LIKE can match both TEXT and BLOB. Their index ranges are disjoint.
        if let Some(prefix) = range.prefix {
            let low = prefix.to_ascii_uppercase();
            let mut high = prefix.to_ascii_lowercase();
            *high.last_mut()? += 1;
            let descending = self.reverse ^ backwards;
            for blob in [descending, !descending] {
                let bound = |s| if blob { Value::Blob(s) } else { Value::Text(s) };
                let sub = Range { low: Some((bound(&low), true)), high: Some((bound(&high), false)), prefix: None };
                if !self.scan(db, sub, backwards, visit)? { return Some(false); }
            }
        } else { return self.scan(db, range, backwards, visit); }
        Some(true)
    }
    fn scan(&self, db: &Database, range: Range, backwards: bool, visit: &mut Visitor) -> Option<bool> {
        let mut scan = Scan { db, index: self, range, backwards, remaining: db.pages, scratch: vec![], fields: vec![], stopped: false };
        scan.walk(self.root, 0, visit)?;
        Some(!scan.stopped)
    }
}

impl Scan<'_> {
    fn read(&mut self, page: &Page, step: usize, visit: Option<&mut Visitor>) -> Option<Ordering> {
        let mut cell = page.cell(if self.backwards { page.n-1-step } else { step })?;
        if !page.leaf { cell = cell.get(4..)?; }
        let len = varint(&mut cell)? as usize;
        let data = self.db.index_payload(cell, len, &mut self.scratch)?;
        let mut row = Row::read(0, data, &mut self.fields)?;
        row.bind_index(self.index.column)?;
        let cmp = if self.range.low.is_none() && self.range.high.is_none() { Ordering::Equal }
            else { self.range.compare(self.index, row.get(self.index.column)?)? };
        if cmp.is_eq() {
            if let Some(f) = visit {
                if !f(&row)? { self.stopped = true; return Some(Ordering::Greater); }
            }
        }
        Some(if self.index.reverse ^ self.backwards { cmp.reverse() } else { cmp })
    }

    fn walk(&mut self, number: u32, depth: usize, visit: &mut Visitor) -> Option<bool> {
        if depth >= 20 { return None; }
        self.remaining = self.remaining.checked_sub(1)?;
        let p = self.db.page(number, true)?;
        if depth != 0 && p.n == 0 { return None; }
        let mut first = 0;
        let descending = self.index.reverse ^ self.backwards;
        let start = if descending { self.range.high } else { self.range.low };
        if start.is_some() {
            let mut end = p.n;
            while first < end {
                let mid = (first+end)/2;
                if self.read(&p, mid, None)?.is_lt() { first = mid + 1; } else { end = mid; }
            }
        }
        for step in first..=p.n {
            if !p.leaf {
                let i = if self.backwards { p.n-step } else { step };
                if !self.walk(p.child(i)?, depth+1, visit)? { return Some(false); }
            }
            if step == p.n { break; }
            let cmp = self.read(&p, step, Some(visit))?;
            if cmp.is_lt() { return None; }
            if cmp.is_gt() { return Some(false); }
        }
        Some(true)
    }
}
