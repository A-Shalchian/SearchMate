use crate::draw;
use crate::editor::{Button, Editor, Shape, Then, Tool};
use crate::shot::{Area, Canvas};

fn editor() -> Editor {
    draw::start();
    let mut c = Canvas::new(1000, 700).unwrap();
    for (i, p) in c.pixels_mut().iter_mut().enumerate() {
        let (x, y) = (i % 1000, i / 1000);
        *p = if (x / 6 + y / 6) % 2 == 0 { 0xffffff } else { (x as u32 / 4) << 16 | 0x4080 };
    }
    let screen = c.all();
    Editor::new(c, vec![Area { x: 50, y: 40, w: 300, h: 200 }, screen], (0, 0), 1.0).unwrap()
}

fn drag(e: &mut Editor, from: (i32, i32), to: (i32, i32)) -> Then {
    e.press(from);
    e.moved(to);
    e.release(to)
}

fn push(e: &mut Editor, b: Button) -> Then {
    let a = e.spot(b).unwrap();
    let at = (a.x + a.w / 2, a.y + a.h / 2);
    let then = e.press(at);
    e.release(at);
    then
}

#[test]
fn a_click_takes_the_window_under_the_mouse() {
    let mut e = editor();
    assert_eq!(drag(&mut e, (60, 60), (60, 60)), Then::Picked);
    assert_eq!(e.picked, Some(Area { x: 50, y: 40, w: 300, h: 200 }));
}

fn two_monitors() -> (Editor, [Area; 2]) {
    draw::start();
    let monitors = [Area { x: 0, y: 0, w: 600, h: 700 }, Area { x: 600, y: 0, w: 400, h: 500 }];
    let window = Area { x: 650, y: 40, w: 200, h: 200 };
    (Editor::new(Canvas::new(1000, 700).unwrap(), vec![window, monitors[0], monitors[1]], (0, 0), 1.0).unwrap(), monitors)
}

#[test]
fn ctrl_a_takes_the_monitor_that_was_clicked_last() {
    let (mut e, [first, second]) = two_monitors();
    e.moved((700, 100));
    assert_eq!((e.typed('\u{1}'), e.picked), (Then::Picked, Some(first)));
    drag(&mut e, (700, 100), (700, 100));
    assert_ne!(e.picked, Some(second));
    assert_eq!((e.typed('\u{1}'), e.picked), (Then::Picked, Some(second)));
    assert_eq!(e.result().map(|r| (r.w, r.h)), Some((400, 500)));
}

#[test]
fn ctrl_a_takes_all_monitors_when_that_is_switched_on() {
    let (mut e, _) = two_monitors();
    e.all_monitors = true;
    e.typed('\u{1}');
    assert_eq!(e.picked, Some(Area { x: 0, y: 0, w: 1000, h: 700 }));
    let close = e.spot(Button::Close).unwrap();
    assert!(close.y + close.h <= 700 && close.x + close.w <= 1000);
    assert!(close.x + close.w <= 600 || close.y + close.h <= 500);
}

#[test]
fn ctrl_a_works_in_the_middle_of_a_drag_or_a_text() {
    let (mut e, [first, _]) = two_monitors();
    e.press((100, 100));
    e.moved((200, 200));
    e.typed('\u{1}');
    e.release((300, 300));
    assert_eq!(e.picked, Some(first));
    push(&mut e, Button::Tool(Tool::Text));
    e.press((100, 100));
    "hi\u{1}".chars().for_each(|c| {
        e.typed(c);
    });
    assert!(e.picked == Some(first) && matches!(&e.shapes[..], [Shape::Text(_, s, _)] if s == "hi"));
}

#[test]
fn the_result_has_exactly_the_picked_pixels() {
    let mut e = editor();
    drag(&mut e, (500, 400), (300, 150));
    let out = e.result().unwrap();
    assert_eq!((out.w, out.h), (200, 250));
    for (x, y) in [(0, 0), (199, 249), (77, 100)] {
        let (sx, sy) = (x + 300, y + 150);
        let want = if (sx / 6 + sy / 6) % 2 == 0 { 0xffffffff } else { 0xff004080 | (sx as u32 / 4) << 16 };
        assert_eq!(out.pixels()[y * 200 + x], want);
    }
}

#[test]
fn drawing_undo_and_text() {
    let mut e = editor();
    drag(&mut e, (100, 100), (900, 500));
    push(&mut e, Button::Tool(Tool::Arrow));
    drag(&mut e, (150, 150), (350, 250));
    push(&mut e, Button::Color);
    push(&mut e, Button::Tool(Tool::Text));
    e.press((400, 150));
    e.release((400, 150));
    "Hi there\u{8}\rtwo".chars().for_each(|c| {
        e.typed(c);
    });
    assert!(matches!(e.shapes.last(), Some(Shape::Text(_, s, _)) if s == "Hi ther\ntwo"));
    push(&mut e, Button::Tool(Tool::Box));
    drag(&mut e, (600, 150), (800, 250));
    push(&mut e, Button::Tool(Tool::Pen));
    drag(&mut e, (600, 300), (800, 320));
    push(&mut e, Button::Tool(Tool::Blur));
    drag(&mut e, (150, 300), (450, 450));
    assert_eq!(e.shapes.len(), 5);
    let back = Canvas::new(1000, 700).unwrap();
    e.moved(e.spot(Button::Tool(Tool::Blur)).map(|a| (a.x + 5, a.y + 5)).unwrap());
    e.paint(back.dc);
    let folder = std::env::temp_dir();
    assert!(draw::save(&back, &folder.join("sm-snap-window.png")));
    assert!(draw::save(&e.result().unwrap(), &folder.join("sm-snap-result.png")));
    e.typed('\u{1a}');
    assert_eq!(e.shapes.len(), 4);
    assert_eq!(e.typed('\r'), Then::Copy);
}

#[test]
fn a_hidden_part_keeps_nothing_of_the_picture() {
    let mut e = editor();
    drag(&mut e, (100, 100), (700, 500));
    push(&mut e, Button::Tool(Tool::Blur));
    drag(&mut e, (150, 150), (350, 350));
    let out = e.result().unwrap();
    let row: Vec<u32> = (55..245).map(|x| out.pixels()[60 * 600 + x]).collect();
    assert!(row.chunk_by(|a, b| a == b).count() < 14);
}

#[test]
fn an_edge_can_be_moved_and_never_leaves_the_screen() {
    let mut e = editor();
    drag(&mut e, (200, 200), (600, 500));
    drag(&mut e, (600, 350), (1500, 350));
    assert_eq!(e.picked, Some(Area { x: 200, y: 200, w: 800, h: 300 }));
}

#[test]
fn the_last_pixels_can_be_picked() {
    let mut e = editor();
    drag(&mut e, (0, 0), (999, 699));
    assert_eq!(e.picked, Some(Area { x: 0, y: 0, w: 1000, h: 700 }));
}

#[test]
fn moving_the_picked_part_keeps_its_size() {
    let mut e = editor();
    drag(&mut e, (200, 200), (600, 500));
    drag(&mut e, (400, 350), (990, 20));
    assert_eq!(e.picked, Some(Area { x: 600, y: 0, w: 400, h: 300 }));
}

#[test]
fn the_buttons_stay_on_the_screen() {
    for to in [(999, 699), (30, 30), (999, 40)] {
        let mut e = editor();
        drag(&mut e, (0, 0), to);
        for b in [Button::Tool(Tool::Box), Button::Close] {
            let a = e.spot(b).unwrap();
            assert_eq!(a.within(&Area { x: 0, y: 0, w: 1000, h: 700 }), a, "{to:?}");
        }
    }
}
