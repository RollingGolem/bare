// Induced sorting on a ring. Sort local minima, then place their predecessors
// in ascending and descending bucket order. Equal rotations form a tie group.
use bare::prelude::Vec;
const EMPTY: u32 = u32::MAX;
const MIN: u8 = 2;

#[inline(always)]
fn tag(kind: &[u8], i: usize) -> u8 { (kind[i / 4] >> (2 * (i % 4))) & 3 }

pub fn rotations(s: &[u8], sa: &mut [u32]) -> usize {
    let ties = sort(s, sa, 256, &mut []);
    let row = sa.iter().position(|&k| k == 0).unwrap();
    if ties == 1 { row } else { row - row % ties + primary(s, sa, ties) }
}

fn sort<T: Copy + Ord + Into<u32>>(s: &[T], sa: &mut [u32], alphabet: usize, spare: &mut [u32]) -> usize {
    let n = s.len();
    let last = s[n - 1];
    let Some(&other) = s.iter().find(|&&b| b != last) else {
        for (i, x) in sa.iter_mut().enumerate() { *x = i as u32; }
        return n;
    };
    let mut kind = vec![0; n.div_ceil(4)];
    let mut small = last < other;
    let mut allocated;
    let ends = if let Some(space) = spare.get_mut(..alphabet) { space.fill(0); space }
        else { allocated = vec![0; alphabet]; &mut allocated[..] };
    for i in (0..n).rev() {
        let b = s[i];
        let prev = s[if i == 0 { n - 1 } else { i - 1 }];
        let t = if small && prev > b { MIN } else { small as u8 };
        kind[i / 4] |= t << (2 * (i % 4));
        if prev != b { small = prev < b; }
        ends[b.into() as usize] += 1;
    }
    for i in 1..alphabet { ends[i] += ends[i-1]; }
    let mut edge = ends.to_vec();
    sa.fill(EMPTY);
    for i in 0..n {
        if tag(&kind, i) == MIN {
            let p = &mut edge[s[i].into() as usize];
            *p -= 1;
            sa[*p as usize] = i as u32;
        }
    }
    induce(s, sa, &kind, ends, &mut edge);

    let mut count = 0;
    for i in 0..n {
        let v = sa[i];
        if tag(&kind, v as usize) == MIN { sa[count] = v; count += 1; }
    }
    // No adjacent minima, so half the array suffices for names by position.
    sa[count..count + n.div_ceil(2)].fill(0);
    let mut names = 1u32;
    let mut prev = sa[0] as usize;
    for i in 0..count {
        let mut a = sa[i] as usize;
        let mut b = prev;
        prev = a;
        if i != 0 {
            loop {
                if s[a] != s[b] || tag(&kind, a) != tag(&kind, b) { names += 1; break; }
                if a != prev && tag(&kind, a) == MIN { break; }
                a = if a + 1 == n { 0 } else { a + 1 };
                b = if b + 1 == n { 0 } else { b + 1 };
            }
        }
        sa[count + prev / 2] = names;
    }
    let ties = if names as usize == count { 1 } else {
        let mut p = n;
        for i in (count..count + n.div_ceil(2)).rev() {
            if sa[i] != 0 { p -= 1; sa[p] = sa[i] - 1; }
        }
        let (head, reduced) = sa.split_at_mut(p);
        let (ordered, spare) = head.split_at_mut(count);
        let ties = sort(reduced, ordered, names as usize, spare);
        let mut m = 0;
        for i in 0..n {
            if tag(&kind, i) == MIN { reduced[m] = i as u32; m += 1; }
        }
        for x in ordered { *x = reduced[*x as usize]; }
        ties
    };

    edge.copy_from_slice(ends);
    sa[count..].fill(EMPTY);
    for i in (0..count).rev() {
        let k = core::mem::replace(&mut sa[i], EMPTY);
        let p = &mut edge[s[k as usize].into() as usize];
        *p -= 1;
        sa[*p as usize] = k;
    }
    induce(s, sa, &kind, ends, &mut edge);
    ties
}

fn induce<T: Copy + Into<u32>>(s: &[T], sa: &mut [u32], kind: &[u8], ends: &[u32], edge: &mut [u32]) {
    edge[0] = 0;
    edge[1..].copy_from_slice(&ends[..ends.len() - 1]);
    for i in 0..sa.len() {
        let k = sa[i];
        if k == EMPTY { continue; }
        let j = if k == 0 { s.len() - 1 } else { k as usize - 1 };
        if tag(kind, j) == 0 {
            let p = &mut edge[s[j].into() as usize];
            sa[*p as usize] = j as u32;
            *p += 1;
        }
    }
    edge.copy_from_slice(ends);
    for i in (0..sa.len()).rev() {
        let k = sa[i];
        if k == EMPTY { continue; }
        let j = if k == 0 { s.len() - 1 } else { k as usize - 1 };
        if tag(kind, j) != 0 {
            let p = &mut edge[s[j].into() as usize];
            *p -= 1;
            sa[*p as usize] = j as u32;
        }
    }
}

// Identical rotations give the same column. Match the reference primary index
// by replaying prefix refinement only in the bucket containing rotation zero.
fn primary(s: &[u8], sa: &mut [u32], ties: usize) -> usize {
    let period = s.len() / ties;
    let count = s[..period].iter().filter(|&&b| b == s[0]).count();
    if count == 1 { return ties - 1; }
    if s.len() > 128 << 10 { bare::heap::trim(); }
    let mut group = Vec::with_capacity(count * ties);
    for i in (0..s.len()).rev() {
        if s[i] == s[0] { group.push((i % period) as u32); }
    }
    *group.last_mut().unwrap() = period as u32;
    let mut active = &mut group[..];
    let mut rank: Vec<u32> = s[..=period].iter().map(|&b| b as u32).collect();
    for chunk in sa.chunks_exact_mut(ties) { chunk[0] %= period as u32; }
    let mut width = 1;
    while active.len() > ties {
        let (mut prev, mut label) = ((u32::MAX, 0), 0);
        // Borrow one duplicate per rotation for the next rank.
        for k in 0..period {
            let i = sa[k * ties] as usize;
            let j = i + width;
            let key = (rank[i], rank[if j < period { j } else { j - period }]);
            label += (key != prev) as u32;
            prev = key;
            sa[i * ties + 1] = label;
        }
        for (key, rows) in rank.iter_mut().zip(sa.chunks_exact_mut(ties)) {
            *key = rows[1];
            rows[1] = rows[0];
        }
        rank[period] = rank[0];
        refine(active, &rank, &mut 0);
        let a = active.partition_point(|&i| rank[i as usize] < rank[0]);
        let b = active.partition_point(|&i| rank[i as usize] <= rank[0]);
        active = &mut active[a..b];
        width *= 2;
    }
    active.iter().position(|&x| x as usize == period).unwrap()
}

fn refine(mut ids: &mut [u32], rank: &[u32], seed: &mut usize) {
    let key = |i: u32| rank[i as usize];
    while ids.len() > 10 {
        let n = ids.len();
        *seed = (*seed * 7621 + 1) & 32767;
        let split = key(ids[[0, (n - 1) / 2, n - 1][*seed % 3]]);
        let (mut a, mut i, mut j, mut b) = (0, 0, n, n);
        while i < j {
            while i < j && key(ids[i]) <= split {
                if key(ids[i]) == split { ids.swap(a, i); a += 1; }
                i += 1;
            }
            while i < j && key(ids[j - 1]) >= split {
                j -= 1;
                if key(ids[j]) == split { b -= 1; ids.swap(b, j); }
            }
            if i < j { j -= 1; ids.swap(i, j); i += 1; }
        }
        let left = i - a;
        let right = b - j;
        let p = left.min(a);
        let q = right.min(n - b);
        for k in 0..p { ids.swap(k, i - p + k); }
        for k in 0..q { ids.swap(i + k, n - q + k); }
        let (lo, rest) = ids.split_at_mut(left);
        let hi = &mut rest[n - left - right..];
        if left <= right { refine(lo, rank, seed); ids = hi; }
        else { refine(hi, rank, seed); ids = lo; }
    }
    for gap in [4, 1] {
        for mut i in (0..ids.len().saturating_sub(gap)).rev() {
            while i + gap < ids.len() && key(ids[i]) > key(ids[i + gap]) {
                ids.swap(i, i + gap);
                i += gap;
            }
        }
    }
}
