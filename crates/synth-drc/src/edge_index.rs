// SPDX-License-Identifier: Apache-2.0

//! The edges of a polygon by where they are, for a line along one axis.
//!
//! A poured plane has tens of thousands of edges, and a check asks about it
//! at every step of every track. A line at one height crosses only the edges
//! that reach that height; this finds them without going through the rest.

use crate::pcb_read::Point;

/// The edges of one polygon, in rows across one axis. Edge `i` goes from
/// point `i` to the next one, the last back to the first.
#[derive(Debug, Clone)]
pub struct EdgeIndex {
    low: i64,
    high: i64,
    /// How much of the axis one row takes, in nanometres.
    step: i64,
    /// Where each row starts in `edges`, and the end of the last.
    starts: Vec<u32>,
    edges: Vec<u32>,
}

impl EdgeIndex {
    /// Index `points` along the axis `key` measures: a height, for example.
    #[must_use]
    pub fn new(points: &[Point], key: impl Fn(Point) -> i64) -> Self {
        let keys: Vec<i64> = points.iter().map(|&p| key(p)).collect();
        let low = keys.iter().copied().min().unwrap_or(0);
        let high = keys.iter().copied().max().unwrap_or(0);
        let count = i64::try_from(keys.len()).unwrap_or(i64::MAX).max(1);
        let span = |i: usize| {
            let (a, b) = (keys[i], keys[(i + 1) % keys.len()]);
            (a.min(b), a.max(b))
        };
        let reach: i64 = (0..keys.len()).map(|i| span(i).1 - span(i).0).sum();
        // A row no thinner than the mean edge keeps the whole index within a
        // few entries an edge.
        let step = ((high - low) / count).max(reach / count).max(1);
        let row = |value: i64| usize::try_from((value - low) / step).unwrap_or(0);

        let mut starts = vec![0_u32; row(high) + 2];
        for i in 0..keys.len() {
            let (from, to) = span(i);
            for r in row(from)..=row(to) {
                starts[r + 1] += 1;
            }
        }
        for r in 1..starts.len() {
            starts[r] += starts[r - 1];
        }
        let mut next = starts.clone();
        let mut edges = vec![0; starts.last().map_or(0, |&n| n as usize)];
        for i in 0..keys.len() {
            let (from, to) = span(i);
            for r in row(from)..=row(to) {
                edges[next[r] as usize] = u32::try_from(i).unwrap_or(u32::MAX);
                next[r] += 1;
            }
        }
        Self {
            low,
            high,
            step,
            starts,
            edges,
        }
    }

    /// Every edge that reaches `value`, each once, among a few that only come
    /// near it.
    #[must_use]
    pub fn near(&self, value: i64) -> &[u32] {
        if value < self.low || value > self.high {
            return &[];
        }
        let row = usize::try_from((value - self.low) / self.step).unwrap_or(0);
        &self.edges[self.starts[row] as usize..self.starts[row + 1] as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever the shape, no edge that reaches a height is missed, and none
    /// is given twice: an even-odd count depends on both.
    #[test]
    fn every_edge_at_a_height_is_found_once() {
        let mut seed = 7_u64;
        let mut next = |below: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            i64::try_from((seed >> 33) % below).unwrap()
        };
        for count in [1, 2, 3, 50, 400] {
            let points: Vec<Point> = (0..count)
                .map(|_| Point::new(next(1000), next(1000) - 500))
                .collect();
            let index = EdgeIndex::new(&points, |p| p.y_nm);
            for y in -510..510 {
                let mut found = index.near(y).to_vec();
                let all = found.len();
                found.sort_unstable();
                found.dedup();
                assert_eq!(found.len(), all, "an edge twice at {y}");
                for i in 0..points.len() {
                    let (a, b) = (points[i].y_nm, points[(i + 1) % points.len()].y_nm);
                    if (a.min(b)..=a.max(b)).contains(&y) {
                        assert!(found.contains(&u32::try_from(i).unwrap()), "{i} at {y}");
                    }
                }
            }
        }
        assert!(EdgeIndex::new(&[], |p| p.y_nm).near(0).is_empty());
    }
}
