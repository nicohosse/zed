use super::*;
use crate::{FontId, GlyphId, ShapedGlyph, ShapedRun, point};

/// A line of `glyphs`, each `(index, is_rtl)` in visual order and ten
/// pixels wide, over `len` bytes.
fn line(glyphs: &[(usize, bool)], len: usize) -> LineLayout {
    let count = glyphs.len();
    let glyphs = glyphs
        .iter()
        .enumerate()
        .map(|(at, &(index, is_rtl))| ShapedGlyph {
            id: GlyphId(0),
            position: point(px(at as f32 * 10.), px(0.)),
            index,
            is_emoji: false,
            is_rtl,
        })
        .collect();

    LineLayout {
        width: px(count as f32 * 10.),
        len,
        runs: vec![ShapedRun {
            font_id: FontId(0),
            glyphs,
        }],
        ..LineLayout::default()
    }
}

/// "abc": three left-to-right letters.
fn latin() -> LineLayout {
    line(&[(0, false), (1, false), (2, false)], 3)
}

/// Three two-byte right-to-left letters, shown in reverse.
fn hebrew() -> LineLayout {
    line(&[(4, true), (2, true), (0, true)], 6)
}

/// "ab" then two two-byte right-to-left letters then "c": "ab", the
/// letters reversed, "c".
fn mixed() -> LineLayout {
    line(
        &[(0, false), (1, false), (4, true), (2, true), (6, false)],
        7,
    )
}

#[test]
fn a_caret_in_left_to_right_text_sits_before_its_character() {
    let latin = latin();

    assert_eq!(latin.caret_x(0, Affinity::Downstream), px(0.));
    assert_eq!(latin.caret_x(2, Affinity::Downstream), px(20.));
    assert_eq!(latin.caret_x(3, Affinity::Downstream), px(30.));
}

#[test]
fn a_caret_in_right_to_left_text_sits_right_of_its_character() {
    let hebrew = hebrew();

    assert_eq!(hebrew.caret_x(0, Affinity::Downstream), px(30.));
    assert_eq!(hebrew.caret_x(2, Affinity::Downstream), px(20.));
    assert_eq!(hebrew.caret_x(6, Affinity::Downstream), px(0.));
}

#[test]
fn where_directions_meet_the_affinity_picks_the_side() {
    let mixed = mixed();

    // Index 2 ends "ab" at 20 and starts the right-to-left run at its
    // right edge, 40.
    assert_eq!(mixed.caret_x(2, Affinity::Upstream), px(20.));
    assert_eq!(mixed.caret_x(2, Affinity::Downstream), px(40.));
    // Index 6 ends the right-to-left run at its left edge, 20, and starts
    // "c" at 40.
    assert_eq!(mixed.caret_x(6, Affinity::Upstream), px(20.));
    assert_eq!(mixed.caret_x(6, Affinity::Downstream), px(40.));
}

#[test]
fn a_click_lands_on_the_nearest_boundary_in_either_direction() {
    let hebrew = hebrew();

    assert_eq!(hebrew.caret_for_x(px(28.)), (0, Affinity::Downstream));
    assert_eq!(hebrew.caret_for_x(px(22.)), (2, Affinity::Upstream));
    assert_eq!(hebrew.caret_for_x(px(-5.)), (6, Affinity::Upstream));
    assert_eq!(latin().caret_for_x(px(16.)), (2, Affinity::Upstream));
    assert_eq!(latin().caret_for_x(px(99.)), (3, Affinity::Upstream));
}

#[test]
fn a_click_and_its_caret_agree() {
    let mixed = mixed();

    for x in [3., 17., 24., 36., 44., 48.] {
        let (index, affinity) = mixed.caret_for_x(px(x));
        let caret = mixed.caret_x(index, affinity);
        assert!((caret - px(x)).abs() <= px(5.), "x {x}: caret at {caret:?}");
    }
}

#[test]
fn a_caret_inside_a_ligature_spreads_across_it() {
    let ligature = line(&[(0, false), (3, false)], 4);

    assert_eq!(ligature.caret_x(0, Affinity::Downstream), px(0.));
    let caret = ligature.caret_x(1, Affinity::Downstream);
    assert!((caret - px(10. / 3.)).abs() < px(0.001), "{caret:?}");
}

#[test]
fn the_character_under_a_point_is_its_cluster_in_either_direction() {
    assert_eq!(hebrew().index_for_x(px(5.)), Some(4));
    assert_eq!(mixed().index_for_x(px(35.)), Some(2));
    assert_eq!(latin().index_for_x(px(30.)), None);
}

#[test]
fn an_empty_line_puts_its_caret_at_the_start() {
    let empty = LineLayout::default();

    assert_eq!(empty.caret_x(0, Affinity::Upstream), px(0.));
    assert_eq!(empty.caret_for_x(px(12.)), (0, Affinity::Downstream));
}

#[test]
fn a_range_across_directions_shows_as_separate_spans() {
    let mixed = mixed();

    // "b" and the first right-to-left letter: "b" at 10..20 and that
    // letter, the right one of the pair, at 30..40.
    let spans: Vec<_> = mixed.spans_for_range(1..4).into_iter().collect();
    assert_eq!(spans, [px(10.)..px(20.), px(30.)..px(40.)]);
}

#[test]
fn a_range_in_one_direction_shows_as_one_span() {
    let spans: Vec<_> = hebrew().spans_for_range(0..4).into_iter().collect();
    assert_eq!(spans, [px(10.)..px(30.)]);
    assert!(latin().spans_for_range(1..1).is_empty());
}

/// The x of each caret the arrow keys reach from `start`, moving one way
/// until the line's edge.
fn walk(layout: &LineLayout, start: (usize, Affinity), rightward: bool) -> Vec<f32> {
    let mut at = start;
    let mut xs = Vec::new();
    while let Some(next) = layout.caret_beside(at.0, at.1, rightward) {
        xs.push(f32::from(layout.caret_x(next.0, next.1)));
        at = next;
    }
    xs
}

#[test]
fn the_arrow_keys_cross_mixed_text_one_letter_at_a_time_in_screen_order() {
    let layout = mixed();
    let right = walk(&layout, (0, Affinity::Downstream), true);
    assert_eq!(right, [10., 20., 30., 40., 50.]);

    let left = walk(&layout, (7, Affinity::Upstream), false);
    assert_eq!(left, [40., 30., 20., 10., 0.]);
}

#[test]
fn the_right_arrow_moves_back_through_right_to_left_text() {
    let layout = hebrew();
    assert_eq!(
        layout.caret_beside(6, Affinity::Upstream, true),
        Some((4, Affinity::Downstream))
    );
    assert_eq!(layout.caret_beside(0, Affinity::Downstream, true), None);
}
