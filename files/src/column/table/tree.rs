use super::*;

#[derive(Clone, Copy)]
pub(super) struct Node {
    pub row: usize,
    pub depth: usize,
    pub last: bool,
}

impl Table {
    pub(super) fn tree(&mut self, data: &Cells, id: usize, parent: usize) {
        let n = self.rows.len();
        let mut children = vec![vec![]; n+1];
        let mut parents: Vec<_> = (0..n).filter_map(|r| self.field(data, r, parent).map(|(s, _)| (s, r))).collect();
        parents.sort_unstable();
        let mut links = vec![n; n];
        let mut count = vec![0usize; n+1];
        for p in 0..n {
            let Some((key, _)) = self.field(data, p, id) else { continue };
            let k = parents.partition_point(|e| e.0 < key);
            for &(matched, r) in &parents[k..] {
                if matched != key { break; }
                if r == p { continue; }
                // Later rows with a matching ID take over children unless that makes a cycle.
                if count[r] > 0 {
                    let mut a = p;
                    while a != n && a != r { a = links[a]; }
                    if a == r { continue; }
                }
                if links[r] != n { count[links[r]] -= 1; }
                links[r] = p;
                count[p] += 1;
            }
        }
        for (r, &p) in links.iter().enumerate() { children[p].push(r); }
        let mut stack = vec![(n, 0)];
        while let Some((p, k)) = stack.pop() {
            let Some(&row) = children[p].get(k) else { continue };
            let depth = stack.len();
            self.nodes.push(Node { row, depth, last: k+1 == children[p].len() });
            stack.push((p, k+1));
            stack.push((row, 0));
        }
        for j in 0..self.cols.len() {
            if !self.cols[j].has(TREE) { continue; }
            let mut max = 0;
            for node in &self.nodes {
                max = max.max(self.value(data, node.row, j).1 + 2 * node.depth);
                self.cols[j].sum += 2 * node.depth;
            }
            self.cols[j].width = max;
        }
    }

    pub(super) fn node(&self, i: usize) -> Node {
        self.nodes.get(i).copied().unwrap_or(Node { row: i, depth: 0, last: false })
    }
}

pub(super) fn prefix(out: &mut Vec<u8>, levels: &[bool], continuation: bool) {
    let utf8 = locale::cur(0).utf8;
    for (i, &last) in levels.iter().enumerate() {
        let text = match (i+1 == levels.len() && !continuation, last, utf8) {
            (true, true, true) => "└─", (true, false, true) => "├─",
            (true, true, false) => "\x60-", (true, false, false) => "|-",
            (false, true, _) => "  ", (false, false, true) => "│ ", _ => "| ",
        };
        out.extend_from_slice(text.as_bytes());
    }
}
