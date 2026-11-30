//! Commit graph layout for the Git log: assigns every commit a lane and
//! computes the line segments drawn in each row.
//!
//! Commits arrive newest first. Each lane "waits" for one commit id (the
//! parent of a commit drawn above). A commit takes the lane waiting for it;
//! other lanes waiting for the same commit converge into it (a fork seen from
//! below). Its first parent continues in the commit's lane; further parents
//! (a merge) get a lane of their own, reusing freed lanes first. Parents the
//! caller says will not appear (filtered out, beyond the history) are
//! ignored, so their lanes end instead of running forever.
//!
//! The layout is incremental ([`GraphLayout::extend`]): the log loads in
//! pages, and each page continues the lanes of the previous one, so a
//! history of 100k commits is laid out once, page by page, and the view
//! paints only the rows on screen.

use std::collections::HashSet;

use ferro_services::Commit;

/// A line segment within one half of a row, from lane `from` (at the top of
/// that half) to lane `to` (at its bottom).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    /// Index into the graph palette.
    pub color: usize,
}

/// What to draw for one commit row.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GraphRow {
    /// The lane of the commit's dot.
    pub node: usize,
    pub node_color: usize,
    /// Segments from the top of the row to its middle.
    pub upper: Vec<Edge>,
    /// Segments from the middle of the row to its bottom.
    pub lower: Vec<Edge>,
    /// Lanes in use in this row (for the column width).
    pub width: usize,
}

/// One lane: the commit it leads to (a key of its id) and its color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Lane {
    waiting_for: u64,
    color: usize,
}

/// A 64-bit key of a commit id. Comparing keys instead of strings keeps
/// the layout free of allocations; a collision among 100k ids has a
/// probability of about 1e-9 and would only misdraw a line.
fn id_key(id: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

/// An incremental commit graph layout: [`GraphLayout::extend`] appends the
/// rows of the next page of the log (newest first) to those already laid
/// out, continuing the lanes that wait for commits further down. A page
/// costs O(commits × lanes) with no allocation besides each row's edges.
#[derive(Debug, Default, Clone)]
pub struct GraphLayout {
    lanes: Vec<Option<Lane>>,
    next_color: usize,
    rows: Vec<GraphRow>,
    /// The widest row so far (the graph column's width).
    max_width: usize,
}

impl GraphLayout {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn rows(&self) -> &[GraphRow] {
        &self.rows
    }

    pub fn into_rows(self) -> Vec<GraphRow> {
        self.rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The widest row laid out so far, at least 1.
    pub fn max_width(&self) -> usize {
        self.max_width.max(1)
    }

    /// Lay out `commits`, which follow the commits already laid out.
    /// `has_parent(id)` says whether a parent will appear in the list (now
    /// or in a later page); lanes to other parents are not drawn.
    pub fn extend<'a>(
        &mut self,
        commits: impl IntoIterator<Item = &'a Commit>,
        has_parent: impl Fn(&str) -> bool,
    ) {
        let mut waiting: Vec<usize> = Vec::new();
        let mut parents: Vec<u64> = Vec::new();
        for commit in commits {
            let key = id_key(&commit.id);
            let lanes = &mut self.lanes;
            let before_len = lanes.len();
            waiting.clear();
            waiting.extend(
                lanes
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| l.is_some_and(|l| l.waiting_for == key))
                    .map(|(ix, _)| ix),
            );

            // The node's lane: the first lane waiting for it, else a free lane.
            let (node, node_color) = match waiting.first() {
                Some(&ix) => (ix, lanes[ix].map(|l| l.color).unwrap_or(0)),
                None => {
                    let color = self.next_color;
                    self.next_color += 1;
                    (free_lane(lanes), color)
                }
            };

            // Upper half: lanes pass through, or converge into the node.
            let mut upper = Vec::with_capacity(before_len);
            // Lower half: lanes not ending here pass straight through.
            let mut lower = Vec::with_capacity(before_len + 1);
            for (ix, lane) in lanes.iter().enumerate() {
                let Some(lane) = lane else { continue };
                let ends_here = waiting.contains(&ix);
                upper.push(Edge {
                    from: ix,
                    to: if ends_here { node } else { ix },
                    color: lane.color,
                });
                if ix != node && !ends_here {
                    lower.push(Edge {
                        from: ix,
                        to: ix,
                        color: lane.color,
                    });
                }
            }
            if node == lanes.len() {
                lanes.push(None);
            }
            for &ix in &waiting {
                lanes[ix] = None;
            }

            // Parents.
            parents.clear();
            parents.extend(
                commit
                    .parents
                    .iter()
                    .filter(|p| has_parent(p))
                    .map(|p| id_key(p)),
            );
            for (n, &parent) in parents.iter().enumerate() {
                let existing = lanes
                    .iter()
                    .position(|l| l.is_some_and(|l| l.waiting_for == parent))
                    // The first parent stays in the node's lane when that
                    // lane is further left: the other lane converges into
                    // it later, which keeps first-parent history straight.
                    .filter(|&ix| !(n == 0 && ix > node && lanes[node].is_none()));
                let (ix, color) = match existing {
                    Some(ix) => (ix, lanes[ix].map(|l| l.color).unwrap_or(0)),
                    None => {
                        let (ix, color) = if n == 0 && lanes[node].is_none() {
                            (node, node_color)
                        } else {
                            let ix = free_lane(lanes);
                            if ix == lanes.len() {
                                lanes.push(None);
                            }
                            let color = self.next_color;
                            self.next_color += 1;
                            (ix, color)
                        };
                        lanes[ix] = Some(Lane {
                            waiting_for: parent,
                            color,
                        });
                        (ix, color)
                    }
                };
                lower.push(Edge {
                    from: node,
                    to: ix,
                    color,
                });
            }

            while lanes.last().is_some_and(Option::is_none) {
                lanes.pop();
            }
            let width = before_len
                .max(lanes.len())
                .max(node + 1)
                .max(lower.iter().map(|e| e.to + 1).max().unwrap_or(0));
            self.max_width = self.max_width.max(width);
            self.rows.push(GraphRow {
                node,
                node_color,
                upper,
                lower,
                width,
            });
        }
    }
}

/// Lay out `commits` (newest first, a complete list): parents not in the
/// list end their lane.
pub fn layout_graph(commits: &[Commit]) -> Vec<GraphRow> {
    let present: HashSet<&str> = commits.iter().map(|c| c.id.as_str()).collect();
    let mut layout = GraphLayout::new();
    layout.extend(commits, |p| present.contains(p));
    layout.into_rows()
}

fn free_lane(lanes: &[Option<Lane>]) -> usize {
    lanes
        .iter()
        .position(Option::is_none)
        .unwrap_or(lanes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(id: &str, parents: &[&str]) -> Commit {
        Commit {
            id: id.into(),
            parents: parents.iter().map(|p| p.to_string()).collect(),
            author: "A".into(),
            timestamp: 0,
            subject: id.into(),
            body: String::new(),
            refs: Vec::new(),
            files: Vec::new(),
        }
    }

    #[test]
    fn linear_history_uses_one_lane() {
        let log = vec![commit("c", &["b"]), commit("b", &["a"]), commit("a", &[])];
        let rows = layout_graph(&log);
        assert!(rows.iter().all(|r| r.node == 0 && r.width == 1));
        assert!(rows[0].upper.is_empty(), "nothing above the newest commit");
        assert_eq!(
            rows[1].upper,
            vec![Edge {
                from: 0,
                to: 0,
                color: 0
            }]
        );
        assert!(rows[2].lower.is_empty(), "the root has no parents");
    }

    #[test]
    fn a_merge_opens_a_lane_that_joins_back() {
        // m merges f (feature) into b (main); both come from a.
        let log = vec![
            commit("m", &["b", "f"]),
            commit("f", &["a"]),
            commit("b", &["a"]),
            commit("a", &[]),
        ];
        let rows = layout_graph(&log);
        // The merge forks into two lanes.
        assert_eq!(rows[0].node, 0);
        assert_eq!(rows[0].lower.len(), 2);
        assert_eq!(rows[0].lower[1].to, 1);
        // f sits in lane 1, b in lane 0.
        assert_eq!(rows[1].node, 1);
        assert_eq!(rows[2].node, 0);
        // At a both lanes converge into lane 0.
        assert_eq!(rows[3].node, 0);
        assert!(rows[3].upper.iter().any(|e| e.from == 1 && e.to == 0));
        assert_eq!(rows[3].width, 2);
    }

    #[test]
    fn freed_lanes_are_reused() {
        // Two merges, one after another: the second feature lane reuses
        // the lane the first one freed.
        let log = vec![
            commit("m2", &["m1", "g"]),
            commit("g", &["m1"]),
            commit("m1", &["a", "f"]),
            commit("f", &["a"]),
            commit("a", &[]),
        ];
        let rows = layout_graph(&log);
        assert_eq!(rows[1].node, 1);
        assert_eq!(rows[3].node, 1, "f reuses lane 1");
        assert!(rows.iter().all(|r| r.width <= 2));
    }

    #[test]
    fn parents_outside_the_list_end_their_lane() {
        let log = vec![commit("b", &["a", "zzz"]), commit("a", &["missing"])];
        let rows = layout_graph(&log);
        assert_eq!(rows[0].lower.len(), 1);
        assert!(rows[1].lower.is_empty());
    }

    #[test]
    fn independent_roots_get_separate_lanes() {
        let log = vec![commit("x", &[]), commit("y", &["z"]), commit("z", &[])];
        let rows = layout_graph(&log);
        assert_eq!(rows[0].node, 0);
        assert_eq!(rows[1].node, 0, "x ended, its lane is free again");
    }

    #[test]
    fn paged_layout_matches_the_whole_layout() {
        let log = vec![
            commit("m2", &["m1", "g"]),
            commit("g", &["m1"]),
            commit("m1", &["a", "f"]),
            commit("f", &["a"]),
            commit("a", &["root"]),
            commit("root", &[]),
        ];
        let whole = layout_graph(&log);
        let mut paged = GraphLayout::new();
        paged.extend(&log[..3], |_| true);
        paged.extend(&log[3..], |_| true);
        assert_eq!(paged.rows(), &whole[..]);
        assert_eq!(paged.max_width(), 2);
    }
}
