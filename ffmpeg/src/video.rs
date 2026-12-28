use super::*;
use filter::{Plan, Rate};
use pixels::{Layout, Pix, Transform};
use source::{Aspect, Source};

mod filter;
mod mux;
mod pixels;
mod source;

#[derive(PartialEq)]
enum Join { Single, Horizontal, Vertical, Concat }

struct Graph {
    inputs: Vec<Source>,
    join: Join,
    layout: Layout,
    count: usize,
    filters: Word,
    stack: Vec<u8>,
}

impl Graph {
    fn open(j: &Job) -> Option<Self> {
        let mut inputs = Vec::new();
        let mut bytes = 0;
        for f in &j.inputs {
            let mut src = Source::open(f,source::png::Use::for_job(j))?;
            bytes += src.layout.len();
            if bytes > 64 << 20 || src.count == 0 { return None; }
            if j.inputs.len() > 1 { src.unpack_png(None)?; }
            inputs.push(src);
        }
        let first = &inputs[0];
        let (mut layout, mut count) = (first.layout, first.count);
        let mut expr = j.complex;
        if !j.map.is_empty() && !expr.is_empty() {
            let label = j.map.strip_prefix('[')?.strip_suffix(']')?;
            if label.is_empty() || !label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') { return None; }
            expr = expr.strip_suffix(j.map)?;
        }
        if expr.starts_with('[') {
            for i in 0..inputs.len() {
                let (label,rest) = expr.strip_prefix('[')?.split_once(']')?;
                let n = label.strip_suffix(":v:0").or_else(|| label.strip_suffix(":v")).unwrap_or(label);
                if number(n)? != i { return None; }
                expr = rest;
            }
        }
        if inputs.len() == 1 {
            let filters = if j.complex.is_empty() { j.filter } else if !expr.is_empty() { expr } else { return None };
            if count == usize::MAX {
                if filters.contains("fps") || filters.contains("select") { return None; }
                count = if let Some(t) = j.out.duration { first.rate.ticks(t) } else { j.frames? };
                count += first.rate.ticks(j.out.seek);
            }
            return Some(Self { inputs, join: Join::Single, layout, count, filters, stack: Vec::new() });
        }
        if expr.ends_with(',') { return None; }
        let (key,filters) = expr.split_once(',').unwrap_or((expr,""));
        if key.ends_with('=') { return None; }
        let (key,opts) = key.split_once('=').unwrap_or((key,""));
        let join = match key {
            "hstack" => Join::Horizontal, "vstack" => Join::Vertical,
            "concat" if opts == format!("n={}:v=1:a=0",inputs.len()) => Join::Concat,
            _ => return None,
        };
        if join != Join::Concat {
            let n = if opts.is_empty() { 2 } else { number(opts.strip_prefix("inputs=").unwrap_or(opts))? };
            if n != inputs.len() { return None; }
        }
        for s in &inputs[1..] {
            if s.rate != first.rate || s.layout.pix != layout.pix || s.aspect != first.aspect || s.unusual || first.unusual ||
                s.count == usize::MAX || count == usize::MAX { return None; }
            match join {
                Join::Horizontal if s.layout.h == layout.h => layout.w += s.layout.w,
                Join::Vertical if s.layout.w == layout.w => layout.h += s.layout.h,
                Join::Concat if s.layout == layout => count += s.count,
                _ => return None,
            }
            if join != Join::Concat && count != s.count { return None; }
        }
        let layout = Layout::new(layout.w,layout.h,layout.pix)?;
        let stack = if join == Join::Concat { Vec::new() } else { buffer(layout.len())? };
        Some(Self { inputs, join, layout, count, filters, stack })
    }

    fn read(&mut self, mut index: usize) -> Option<&[u8]> {
        if matches!(self.join,Join::Single | Join::Concat) {
            for s in &mut self.inputs {
                if index < s.count { return s.read(index); }
                index -= s.count;
            }
            return None;
        }
        let mut offset = [0;3];
        for s in &mut self.inputs {
            let layout = s.layout;
            let frame = s.read(index)?;
            for (i,at) in offset.iter_mut().enumerate().take(layout.pix.planes()) {
                let (p,q) = (layout.plane(i),self.layout.plane(i));
                let bytes = &frame[p.start..p.end()];
                let dst = &mut self.stack[q.start+*at..q.end()];
                if self.join == Join::Vertical {
                    dst[..bytes.len()].copy_from_slice(bytes);
                    *at += bytes.len();
                } else {
                    for (row,out) in bytes.chunks_exact(p.stride()).zip(dst.chunks_mut(q.stride())) {
                        out[..row.len()].copy_from_slice(row);
                    }
                    *at += p.stride();
                }
            }
        }
        Some(&self.stack)
    }
}

pub fn convert(j: &Job, sink: &mut Sink) -> Option<()> {
    let mut graph = Graph::open(j)?;
    let first = &graph.inputs[0];
    let mut plan = Plan::new(graph.layout,first.rate,graph.count)?;
    plan.filters(graph.filters)?;
    plan.finish(j)?;
    let output = mux::Mux::new(j,first,&mut plan,sink)?;
    let dst = plan.pixels.dst;
    if dst.len()*plan.frames.len() > 1 << 30 { return None; }
    graph.inputs[0].unpack_png((!matches!(sink.target,Target::Null)).then_some(&mut plan.pixels))?;
    let mut scratch = if plan.pixels.identity() { Vec::new() } else { buffer(dst.len())? };
    let mut frames = plan.frames.as_slice();
    let validate = matches!(sink.target, Target::Null) || graph.inputs.iter().any(Source::framed);
    let mut work = 0usize;
    for index in 0..graph.count {
        let needed = frames.first().is_some_and(|f| f.index == index);
        if !needed && !validate { continue; }
        work += graph.layout.len();
        if work > 1 << 30 { return None; }
        let input = graph.read(index)?;
        if !needed { continue; }
        let bytes = if plan.pixels.identity() { input } else {
            plan.pixels.paint(input,&mut scratch);
            &scratch
        };
        while frames.first().is_some_and(|f| f.index == index) {
            output.write(dst,frames[0].pts,bytes,sink)?;
            frames = &frames[1..];
        }
        if frames.is_empty() && (j.frames.is_some() || j.out.duration.is_some()) { break; }
    }
    for s in &graph.inputs { s.check()?; }
    frames.is_empty().then_some(())
}
