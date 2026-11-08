//! Structured control flow from the dominator tree (Ramsey, "Beyond Relooper", ADR-0036
//! decision 4). A merge node becomes a labelled block after the code that reaches it, a loop
//! header a labelled `for (;;)`, a back edge `continue` and a forward edge to a merge `break`.

/// The shape of a function's control-flow graph.
pub(crate) struct Cfg {
    /// Reverse postorder index of each reachable block.
    pub rpo: Vec<Option<usize>>,
    /// Reachable blocks in reverse postorder.
    pub order: Vec<usize>,
    /// Immediate dominator of each reachable block (the entry is its own).
    pub idom: Vec<usize>,
    /// Blocks some later block branches back to.
    pub loop_header: Vec<bool>,
    /// Blocks with two or more forward edges into them.
    pub merge: Vec<bool>,
}

impl Cfg {
    pub fn new(succ: Vec<Vec<usize>>) -> Result<Cfg, String> {
        let n = succ.len();
        let mut post = Vec::new();
        let mut seen = vec![false; n];
        let mut stack = vec![(0usize, 0usize)];
        if n == 0 {
            return Err("a function with no blocks".to_owned());
        }
        seen[0] = true;
        while let Some(&mut (b, ref mut i)) = stack.last_mut() {
            if let Some(&s) = succ[b].get(*i) {
                *i += 1;
                if !seen[s] {
                    seen[s] = true;
                    stack.push((s, 0));
                }
            } else {
                post.push(b);
                stack.pop();
            }
        }
        let order: Vec<usize> = post.into_iter().rev().collect();
        let mut rpo = vec![None; n];
        for (i, &b) in order.iter().enumerate() {
            rpo[b] = Some(i);
        }
        let mut preds = vec![Vec::new(); n];
        for &b in &order {
            for &s in &succ[b] {
                preds[s].push(b);
            }
        }
        // Cooper, Harvey and Kennedy's iterative dominators.
        let mut idom: Vec<Option<usize>> = vec![None; n];
        idom[0] = Some(0);
        let intersect = |idom: &[Option<usize>], mut a: usize, mut b: usize| -> usize {
            while a != b {
                while rpo[a] > rpo[b] {
                    a = idom[a].unwrap_or(0);
                }
                while rpo[b] > rpo[a] {
                    b = idom[b].unwrap_or(0);
                }
            }
            a
        };
        let mut changed = true;
        while changed {
            changed = false;
            for &b in order.iter().skip(1) {
                let mut new: Option<usize> = None;
                for &p in &preds[b] {
                    if idom[p].is_some() {
                        new = Some(match new {
                            None => p,
                            Some(x) => intersect(&idom, p, x),
                        });
                    }
                }
                if new.is_some() && idom[b] != new {
                    idom[b] = new;
                    changed = true;
                }
            }
        }
        let idom: Vec<usize> = idom.into_iter().map(|d| d.unwrap_or(0)).collect();
        let dominates = |a: usize, mut b: usize| loop {
            if a == b {
                return true;
            }
            if b == 0 {
                return false;
            }
            b = idom[b];
        };
        let mut loop_header = vec![false; n];
        let mut forward = vec![0usize; n];
        for &b in &order {
            for &s in &succ[b] {
                if dominates(s, b) {
                    loop_header[s] = true;
                } else if rpo[s] <= rpo[b] {
                    return Err("an irreducible control-flow graph".to_owned());
                } else {
                    forward[s] += 1;
                }
            }
        }
        let merge = forward.iter().map(|&f| f >= 2).collect();
        Ok(Cfg {
            rpo,
            order,
            idom,
            loop_header,
            merge,
        })
    }

    /// The merge nodes `x` immediately dominates, in reverse postorder.
    pub fn merge_children(&self, x: usize) -> Vec<usize> {
        let mut out: Vec<usize> = self
            .order
            .iter()
            .copied()
            .filter(|&b| b != x && self.idom[b] == x && self.merge[b])
            .collect();
        out.sort_by_key(|&b| self.rpo[b]);
        out
    }

    /// Whether an edge from `src` to `dst` goes back to a loop header.
    pub fn is_back_edge(&self, src: usize, dst: usize) -> bool {
        self.loop_header[dst] && self.rpo[dst] <= self.rpo[src]
    }
}
