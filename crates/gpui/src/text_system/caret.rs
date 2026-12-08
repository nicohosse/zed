//! Caret placement and hit testing in text of either direction.
//!
//! A shaped line lists its glyphs in visual order, left to right, each with
//! the byte index its cluster starts at and the direction it sets in. A
//! byte index where text of two directions meets has two places on screen:
//! the end of the cluster before it and the start of the cluster after it.
//! An [`Affinity`] says which one a caret takes, as Parley's cursor and the
//! platform text views do.

use std::ops::Range;

use smallvec::SmallVec;

use crate::{LineLayout, Pixels, px};

/// Which cluster a caret at a byte index sits against, where the clusters
/// on either side of the index are not next to each other on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Affinity {
    /// Against the cluster that ends at the index: where a caret lands
    /// after typing or moving forward over that cluster.
    Upstream,
    /// Against the cluster that starts at the index, the usual place.
    #[default]
    Downstream,
}

/// One cluster of a shaped line: the text it shows and where it draws.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cluster {
    /// The byte index its text starts at.
    start: usize,
    /// The byte index its text ends at.
    end: usize,
    /// Its left edge.
    left: Pixels,
    /// Its right edge.
    right: Pixels,
    /// Whether its text runs right to left.
    is_rtl: bool,
}

impl Cluster {
    /// Where its text is at `index`, a byte index inside it, spreading a
    /// cluster of several characters, such as a ligature, evenly.
    fn x_at(&self, index: usize) -> Pixels {
        let length = self.end.saturating_sub(self.start).max(1) as f32;
        let share = index.saturating_sub(self.start).min(self.end - self.start) as f32 / length;
        let width = self.right - self.left;

        if self.is_rtl {
            self.right - width * share
        } else {
            self.left + width * share
        }
    }

    /// The caret at its right edge.
    const fn right_edge(&self) -> (usize, Affinity) {
        if self.is_rtl {
            (self.start, Affinity::Downstream)
        } else {
            (self.end, Affinity::Upstream)
        }
    }

    /// The caret at its left edge.
    const fn left_edge(&self) -> (usize, Affinity) {
        if self.is_rtl {
            (self.end, Affinity::Upstream)
        } else {
            (self.start, Affinity::Downstream)
        }
    }
}

/// The position in `clusters` of the cluster a caret at byte `index` sits
/// against: the one `affinity` names at a cluster boundary, otherwise the
/// one the index falls inside.
fn against(clusters: &[Cluster], index: usize, affinity: Affinity) -> Option<usize> {
    let starting = || clusters.iter().position(|cluster| cluster.start == index);
    let ending = || clusters.iter().position(|cluster| cluster.end == index);

    let boundary = match affinity {
        Affinity::Downstream => starting().or_else(ending),
        Affinity::Upstream => ending().or_else(starting),
    };

    boundary.or_else(|| {
        clusters
            .iter()
            .position(|cluster| cluster.start < index && index < cluster.end)
    })
}

impl LineLayout {
    /// The line's clusters in visual order, left to right.
    fn clusters(&self) -> SmallVec<[Cluster; 32]> {
        let glyphs = || self.runs.iter().flat_map(|run| &run.glyphs);

        let mut starts: SmallVec<[usize; 32]> = glyphs().map(|glyph| glyph.index).collect();
        starts.sort_unstable();
        starts.dedup();
        let end_of = |start: usize| {
            let next = starts.partition_point(|index| *index <= start);
            starts.get(next).copied().unwrap_or(self.len).max(start)
        };

        let mut clusters: SmallVec<[Cluster; 32]> = SmallVec::new();
        for glyph in glyphs() {
            match clusters.last_mut() {
                Some(last) if last.start == glyph.index => {
                    last.left = last.left.min(glyph.position.x);
                }
                _ => clusters.push(Cluster {
                    start: glyph.index,
                    end: end_of(glyph.index),
                    left: glyph.position.x,
                    right: glyph.position.x,
                    is_rtl: glyph.is_rtl,
                }),
            }
        }

        for at in 0..clusters.len() {
            let next_left = clusters.get(at + 1).map_or(self.width, |next| next.left);
            clusters[at].right = next_left.max(clusters[at].left);
        }
        clusters
    }

    /// Where a caret at byte `index` draws, against the cluster `affinity`
    /// names when the index is a cluster boundary. A caret inside a cluster,
    /// such as a ligature, spreads across it.
    pub fn caret_x(&self, index: usize, affinity: Affinity) -> Pixels {
        let clusters = self.clusters();
        against(&clusters, index, affinity).map_or_else(
            || if index == 0 { px(0.) } else { self.width },
            |at| clusters[at].x_at(index),
        )
    }

    /// The caret one cluster to the right of the caret at byte `index`, or
    /// to its left, moving by what the screen shows rather than by the
    /// order of the text, as the arrow keys do on most platforms. Text of
    /// either direction moves the same way under the keys. `None` at the
    /// line's edge.
    pub fn caret_beside(
        &self,
        index: usize,
        affinity: Affinity,
        rightward: bool,
    ) -> Option<(usize, Affinity)> {
        let clusters = self.clusters();
        let at = against(&clusters, index, affinity)?;
        let cluster = &clusters[at];
        let x = cluster.x_at(index);

        if rightward {
            if x < cluster.right {
                return Some(cluster.right_edge());
            }
            clusters.get(at + 1).map(Cluster::right_edge)
        } else {
            if x > cluster.left {
                return Some(cluster.left_edge());
            }
            at.checked_sub(1)
                .and_then(|before| clusters.get(before))
                .map(Cluster::left_edge)
        }
    }

    /// The caret position nearest `x`: the byte index of the cluster
    /// boundary closest to it and the side of the cluster it sits against.
    pub fn caret_for_x(&self, x: Pixels) -> (usize, Affinity) {
        let clusters = self.clusters();
        let (Some(first), Some(last)) = (clusters.first(), clusters.last()) else {
            return (0, Affinity::Downstream);
        };

        let cluster = if x < first.left {
            first
        } else {
            clusters
                .iter()
                .find(|cluster| x < cluster.right)
                .unwrap_or(last)
        };

        let leftward = x < cluster.left + (cluster.right - cluster.left) / 2.;
        if leftward != cluster.is_rtl {
            (cluster.start, Affinity::Downstream)
        } else {
            (cluster.end, Affinity::Upstream)
        }
    }

    /// The spans of the line, left to right, that show the text of byte
    /// `range`: one span in text of one direction, and as many as the range
    /// breaks into where directions mix, since logically adjacent text is
    /// not always adjacent on screen. Touching spans join.
    pub fn spans_for_range(&self, range: Range<usize>) -> SmallVec<[Range<Pixels>; 2]> {
        let mut spans: SmallVec<[Range<Pixels>; 2]> = SmallVec::new();
        if range.is_empty() {
            return spans;
        }

        for cluster in self.clusters() {
            let start = range.start.max(cluster.start);
            let end = range.end.min(cluster.end);
            if start >= end {
                continue;
            }

            let (one, other) = (cluster.x_at(start), cluster.x_at(end));
            let span = one.min(other)..one.max(other);
            match spans.last_mut() {
                Some(last) if last.end >= span.start => last.end = last.end.max(span.end),
                _ => spans.push(span),
            }
        }
        spans
    }

    /// The byte index of the cluster under `x`, if `x` falls on one.
    pub fn cluster_index_for_x(&self, x: Pixels) -> Option<usize> {
        self.clusters()
            .iter()
            .find(|cluster| cluster.left <= x && x < cluster.right)
            .map(|cluster| cluster.start)
    }
}

#[cfg(test)]
mod tests;
