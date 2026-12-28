use super::*;

#[derive(Clone, Copy, Default)]
struct Code { word: u16, len: u8 }

// Merge two ordered queues, one of leaves and one of internal nodes.
fn tree(out: &mut Vec<u8>, freq: &[u32; 256]) -> Option<[Code; 256]> {
    let mut leaves = [0u32; 256];
    let (mut n, mut last) = (0, 0);
    for (i, &f) in freq.iter().enumerate() {
        if f == 0 { continue; }
        leaves[n] = f << 8 | i as u32;
        n += 1;
        last = i;
    }
    let leaves = &mut leaves[..n];
    leaves.sort_unstable();
    let mut sums = [u32::MAX; 256];
    let mut parent = [0u16; 512];
    let (mut i, mut j) = (0, 0);
    for k in 0..n - 1 {
        let mut sum = 0;
        for _ in 0..2 {
            if i < n && leaves[i] >> 8 <= sums[j] {
                sum += leaves[i] >> 8;
                parent[i] = (n + k) as u16;
                i += 1;
            } else {
                sum += sums[j];
                parent[n + j] = (n + k) as u16;
                j += 1;
            }
        }
        sums[k] = sum;
    }
    let mut count = [0; 12];
    let mut space = 0;
    for k in (0..2 * n - 2).rev() {
        let d = (parent[parent[k] as usize] + 1).min(11);
        parent[k] = d;
        if k < n { count[d as usize] += 1; space += 2048 >> d; }
    }
    // Splitting a shorter code and removing one clipped leaf frees one slot.
    for _ in 2048..space {
        let d = count[..11].iter().rposition(|&n| n != 0)?;
        count[d] -= 1;
        count[d + 1] += 2;
        count[11] -= 1;
    }
    let max = count.iter().rposition(|&n| n != 0)?;
    let mut weights = [0; 256];
    let mut next = [0u16; 12];
    let mut at = 0;
    for d in (1..=max).rev() {
        for &leaf in &leaves[at..at + count[d]] { weights[leaf as u8 as usize] = (max + 1 - d) as u8; }
        at += count[d];
        next[d - 1] = (next[d] + count[d] as u16) >> 1;
    }
    if !fse::weights(out, &weights[..last]) { return None; }
    let mut table = [Code::default(); 256];
    for (code, w) in table.iter_mut().zip(weights) {
        if w == 0 { continue; }
        let len = max + 1 - w as usize;
        *code = Code { word: next[len], len: len as u8 };
        next[len] += 1;
    }
    Some(table)
}

fn stream(out: &mut Vec<u8>, table: &[Code; 256], mut src: &[u8]) {
    let mut bits = Writer::new(out);
    while let Some((rest, part)) = src.split_last_chunk::<5>() {
        for &s in part.iter().rev() {
            let c = table[s as usize];
            bits.add(c.word as usize, c.len);
        }
        bits.flush();
        src = rest;
    }
    for &s in src.iter().rev() {
        let c = table[s as usize];
        bits.add(c.word as usize, c.len);
    }
    bits.end();
}

fn compressed(out: &mut Vec<u8>, src: &[u8], freq: &[u32; 256]) -> Option<()> {
    let n = src.len();
    let (width, form) = if n < 1024 { (3, 0) } else if n < 16384 { (4, 2) } else { (5, 3) };
    let start = out.len();
    out.resize(start + width, 0);
    let table = tree(out, freq)?;
    if form == 0 { stream(out, &table, src); }
    else {
        let jump = out.len();
        out.resize(jump + 6, 0);
        for (i, part) in src.chunks(n.div_ceil(4)).enumerate() {
            let at = out.len();
            stream(out, &table, part);
            let len = (out.len() - at) as u16;
            if i < 3 { out[jump + i * 2..jump + i * 2 + 2].copy_from_slice(&len.to_le_bytes()); }
        }
    }
    let size = out.len() - start - width;
    if size + width >= n { return None; }
    let head = 2 | (form << 2) | (n << 4) | (size << (4 * width + 2));
    out[start..start + width].copy_from_slice(&head.to_le_bytes()[..width]);
    Some(())
}

pub(super) fn literals(out: &mut Vec<u8>, src: &[u8], only: bool) -> bool {
    let n = src.len();
    let repeat = n > 1 && !only && src[1..] == src[..n - 1];
    if n >= 64 && !repeat {
        let mut freq = [0u32; 256];
        let sample = n.min(4096);
        for &x in &src[..sample] { freq[x as usize] += 1; }
        if sample < 4096 || freq.iter().any(|&f| f > 36) {
            for &x in &src[sample..] { freq[x as usize] += 1; }
            let start = out.len();
            if compressed(out, src, &freq).is_some() { return true; }
            out.truncate(start);
        }
    }
    if only { return false; }
    let (head, width) = if n < 32 { (n << 3, 1) } else if n < 4096 { (n << 4 | 4, 2) } else { (n << 4 | 12, 3) };
    out.extend_from_slice(&(head | repeat as usize).to_le_bytes()[..width]);
    out.extend_from_slice(if repeat { &src[..1] } else { src });
    true
}
