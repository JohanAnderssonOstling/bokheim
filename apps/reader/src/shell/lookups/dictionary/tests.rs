use super::*;

#[test]
fn word_selection_requires_an_unmodified_double_or_fourth_click_without_a_drag() {
    let mut click = WordClick::default();
    let position = point(px(100.0), px(100.0));
    for (count, button, distance, modified, expected) in [
        (1, MouseButton::Left, 0.0, false, false),
        (2, MouseButton::Left, 0.0, false, true),
        (2, MouseButton::Left, 3.0, false, true),
        (2, MouseButton::Left, 4.0, false, false),
        (2, MouseButton::Left, 5.0, false, false),
        (3, MouseButton::Left, 0.0, false, false),
        (4, MouseButton::Left, 0.0, false, true),
        (4, MouseButton::Left, 20.0, false, false),
        (2, MouseButton::Right, 0.0, false, false),
        (2, MouseButton::Left, 20.0, false, false),
        (2, MouseButton::Left, 0.0, true, false),
    ] {
        let modifiers = gpui::Modifiers { shift: modified, ..Default::default() };
        click.begin(&MouseDownEvent { position, button, click_count: count, modifiers, ..Default::default() });
        let release = MouseUpEvent { position: position + point(px(distance), px(0.0)), button, click_count: count, modifiers };
        assert_eq!(click.finish(&release), expected);
        assert!(!click.finish(&release), "a pointer release must be consumed only once");
    }
}

#[test]
fn word_click_yields_to_short_word_selection_drags() {
    let position = point(px(100.0), px(100.0));
    for (dx, dy, dragged) in [(2.0, 2.0, false), (4.0, 0.0, true), (5.0, 0.0, true), (3.0, 3.0, true)] {
        let mut click = WordClick::default();
        click.begin(&MouseDownEvent { position, button: MouseButton::Left, click_count: 2, ..Default::default() });
        let end = position + point(px(dx), px(dy));
        click.moved(end);
        let up = MouseUpEvent { position: end, button: MouseButton::Left, click_count: 2, ..Default::default() };
        assert_eq!(click.finish(&up), !dragged, "motion ({dx}, {dy}) must have one interpretation");
    }
}

#[test]
fn word_lookup_rejects_a_drag_that_returns_to_the_start() {
    let mut click = WordClick::default();
    let position = point(px(100.0), px(100.0));
    let down = MouseDownEvent { position, button: MouseButton::Left, click_count: 2, ..Default::default() };
    let up = MouseUpEvent { position, button: MouseButton::Left, click_count: 2, ..Default::default() };
    for delta in [point(px(20.0), px(0.0)), point(px(0.0), px(20.0)), point(px(4.0), px(0.0)), point(px(3.0), px(3.0))] {
        click.begin(&down);
        click.moved(position + delta);
        click.moved(position);
        assert!(!click.finish(&up));
    }
    click.begin(&down);
    click.moved(position + point(px(2.0), px(2.0)));
    assert!(click.finish(&up), "ordinary pointer jitter remains a double-click");
}
