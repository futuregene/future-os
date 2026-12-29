//! Resolve lineage inside one filing at a time. Recent spans all directories;
//! a workspace, the pinned block and plain chats each keep their own members.

use super::{Model, Row, Section, SessionRow};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Copy, Default)]
pub(super) struct Branch {
    pub depth: usize,
    pub last: bool,
    pub children: usize,
    pub open: bool,
    pub busy: bool,
    pub current: bool,
}

struct Node {
    parent: Option<usize>,
    children: Vec<usize>,
    pending: usize,
    newest: usize,
    busy: bool,
    current: bool,
}

impl Model {
    pub(super) fn append_sessions(
        &mut self,
        sessions: &[SessionRow],
        group: &[usize],
        expanded: &BTreeSet<String>,
        recent: bool,
    ) {
        // Positions are local to this group. An absent parent (including a
        // parent filed elsewhere) leaves a normal, reachable top-level row.
        let ids: HashMap<_, _> = group
            .iter()
            .enumerate()
            .map(|(i, &at)| (sessions[at].id.as_str(), i))
            .collect();
        let mut nodes: Vec<_> = group
            .iter()
            .enumerate()
            .map(|(i, &at)| {
                let session = &sessions[at];
                Node {
                    parent: session
                        .parent_id
                        .as_deref()
                        .and_then(|id| ids.get(id).copied()),
                    children: Vec::new(),
                    pending: 0,
                    newest: i,
                    busy: session.streaming,
                    current: session.current,
                }
            })
            .collect();
        for i in 0..nodes.len() {
            if let Some(parent) = nodes[i].parent {
                nodes[parent].pending += 1;
            }
        }
        // Roll activity up from the leaves, even through a closed branch.
        // Only cycle members remain pending; drop their malformed parent
        // links rather than losing rows or walking a loop forever.
        let mut ready: Vec<_> = (0..nodes.len())
            .filter(|&i| nodes[i].pending == 0)
            .collect();
        while let Some(i) = ready.pop() {
            if let Some(parent) = nodes[i].parent {
                nodes[parent].busy |= nodes[i].busy;
                nodes[parent].current |= nodes[i].current;
                nodes[parent].newest = nodes[parent].newest.min(nodes[i].newest);
                nodes[parent].pending -= 1;
                if nodes[parent].pending == 0 {
                    ready.push(parent);
                }
            }
        }
        // Active siblings use stable creation times; quiet families follow
        // the newest activity anywhere in the branch, even when folded.
        let mut order: Vec<_> = (0..nodes.len()).collect();
        if recent {
            order.sort_by_key(|&i| {
                if nodes[i].busy {
                    (false, Reverse(sessions[group[i]].created_at_ms), 0)
                } else {
                    (true, Reverse(0), nodes[i].newest)
                }
            });
        }
        let mut roots = Vec::new();
        for i in order {
            if let Some(parent) = nodes[i].parent.filter(|_| nodes[i].pending == 0) {
                nodes[parent].children.push(i);
            } else {
                roots.push(i);
            }
        }
        let split =
            recent && roots.iter().any(|&i| nodes[i].busy) && roots.iter().any(|&i| !nodes[i].busy);
        let mut active = split;
        if split {
            self.rows.push(Row::Section(Section::Active));
        }
        let mut stack = Vec::new();
        for root in roots {
            if active && !nodes[root].busy {
                self.rows.push(Row::Section(Section::Earlier));
                active = false;
            }
            stack.push((root, 0, false));
            while let Some((i, depth, last)) = stack.pop() {
                let at = group[i];
                let node = &nodes[i];
                self.rows.push(Row::Session(at));
                if depth == 0 && node.children.is_empty() {
                    continue;
                }
                let open = expanded.contains(&sessions[at].id);
                self.branches.insert(
                    at,
                    Branch {
                        depth,
                        last,
                        children: node.children.len(),
                        open,
                        busy: node.busy,
                        current: node.current,
                    },
                );
                if open {
                    for (n, &child) in node.children.iter().enumerate().rev() {
                        stack.push((child, depth + 1, n + 1 == node.children.len()));
                    }
                }
            }
        }
    }
}
