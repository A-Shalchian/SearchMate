use crate::draw::{self, Painter};
use crate::shot::{Area, Canvas};
use windows_sys::Win32::Graphics::Gdi::HDC;

const ACCENT: u32 = 0xff30a46c;
const BAR: u32 = 0xf5202124;
const INK: u32 = 0xfff2f2f2;
const COLORS: [u32; 5] = [0xffe5484d, 0xffffc53d, 0xff30a46c, 0xff3b82f6, 0xffffffff];
/// The second one is for Windows 10, with the same pictures at the same numbers.
const ICONS: [&str; 2] = ["Segoe Fluent Icons", "Segoe MDL2 Assets"];
const FONT: &str = "Segoe UI";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tool {
    Box,
    Arrow,
    Pen,
    Text,
    Blur,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Button {
    Tool(Tool),
    Color,
    Undo,
    Save,
    Copy,
    Close,
}

const BUTTONS: [(Button, &str, &str); 10] = [
    (Button::Tool(Tool::Box), "\u{e739}", "Box"),
    (Button::Tool(Tool::Arrow), "\u{e72a}", "Arrow"),
    (Button::Tool(Tool::Pen), "\u{ed63}", "Pen"),
    (Button::Tool(Tool::Text), "\u{e8d2}", "Text"),
    (Button::Tool(Tool::Blur), "\u{e75c}", "Hide a part"),
    (Button::Color, "", "Color"),
    (Button::Undo, "\u{e7a7}", "Undo (Ctrl+Z)"),
    (Button::Save, "\u{e74e}", "Save (Ctrl+S)"),
    (Button::Copy, "\u{e8c8}", "Copy (Enter)"),
    (Button::Close, "\u{e711}", "Close (Esc)"),
];

#[derive(Clone, PartialEq, Debug)]
pub enum Shape {
    Box(Area, u32),
    Arrow((i32, i32), (i32, i32), u32),
    Pen(Vec<(i32, i32)>, u32),
    Text((i32, i32), String, u32),
    Blur(Area),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Then {
    Nothing,
    Redraw,
    Picked,
    Copy,
    Save,
    Close,
}

enum Drag {
    None,
    Pick((i32, i32)),
    Shape((i32, i32)),
    Edge((i32, i32), Area, [bool; 4]),
}

pub struct Editor {
    shot: Canvas,
    dark: Canvas,
    targets: Vec<Area>,
    pub picked: Option<Area>,
    pub shapes: Vec<Shape>,
    pub tool: Option<Tool>,
    color: usize,
    drag: Drag,
    mouse: (i32, i32),
    /// Where the mouse was pressed last. Ctrl+A takes the monitor there.
    pressed: (i32, i32),
    /// Ctrl+A takes all monitors together.
    pub all_monitors: bool,
    typing: bool,
    pub scale: f32,
    icons: &'static str,
}

impl Editor {
    pub fn new(shot: Canvas, targets: Vec<Area>, pressed: (i32, i32), scale: f32) -> Option<Editor> {
        let dark = shot.darker()?;
        Some(Editor {
            shot,
            dark,
            targets,
            picked: None,
            shapes: Vec::new(),
            tool: None,
            color: 0,
            drag: Drag::None,
            mouse: (-1, -1),
            pressed,
            all_monitors: false,
            typing: false,
            scale,
            icons: ICONS.into_iter().find(|f| draw::has_font(f)).unwrap_or(FONT),
        })
    }

    fn px(&self, n: f32) -> i32 {
        (n * self.scale).round() as i32
    }

    fn target(&self) -> Option<Area> {
        self.targets.iter().find(|t| t.has(self.mouse)).copied()
    }

    /// The monitors come after the windows.
    fn monitor(&self, at: (i32, i32)) -> Option<Area> {
        self.targets.iter().rev().find(|t| t.has(at)).copied()
    }

    fn pick_all(&mut self) -> Then {
        self.finish_text();
        self.drag = Drag::None;
        self.picked = Some(self.monitor(self.pressed).filter(|_| !self.all_monitors).unwrap_or(self.shot.all()));
        Then::Picked
    }

    /// Below the picked part when there is room, above it or inside it otherwise.
    fn bar(&self, a: Area) -> Area {
        let (w, h, gap) = (self.px(38.0) * BUTTONS.len() as i32 + self.px(8.0), self.px(44.0), self.px(8.0));
        let middle = (a.x + a.w / 2, a.y + a.h / 2);
        let screen = self.monitor(middle).or(self.monitor(self.pressed)).unwrap_or(self.shot.all());
        let bottom = screen.y + screen.h;
        let y = if a.y + a.h + gap + h <= bottom {
            a.y + a.h + gap
        } else if a.y - gap - h >= screen.y {
            a.y - gap - h
        } else {
            (a.y + a.h).min(bottom) - gap - h
        };
        let right = (screen.x + screen.w - w).max(screen.x);
        Area { x: (a.x + a.w - w).clamp(screen.x, right), y, w, h }
    }

    fn button(&self, bar: Area, i: usize) -> Area {
        let (side, pad) = (self.px(38.0), self.px(4.0));
        Area { x: bar.x + pad + side * i as i32, y: bar.y + pad, w: side - self.px(2.0), h: bar.h - pad * 2 }
    }

    #[cfg(test)]
    pub fn spot(&self, which: Button) -> Option<Area> {
        let bar = self.bar(self.picked?);
        BUTTONS.iter().position(|b| b.0 == which).map(|i| self.button(bar, i))
    }

    fn edges(&self, a: Area, (x, y): (i32, i32)) -> Option<[bool; 4]> {
        let near = self.px(7.0);
        let outer = Area { x: a.x - near, y: a.y - near, w: a.w + near * 2, h: a.h + near * 2 };
        let on = [(x - a.x).abs() <= near, (y - a.y).abs() <= near, (x - a.x - a.w).abs() <= near, (y - a.y - a.h).abs() <= near];
        (outer.has((x, y)) && on.contains(&true)).then_some(on)
    }

    /// The mouse stops on the last pixel, and an area ends after it.
    fn to_the_end(&self, (x, y): (i32, i32)) -> (i32, i32) {
        (if x >= self.shot.w - 1 { self.shot.w } else { x }, if y >= self.shot.h - 1 { self.shot.h } else { y })
    }

    pub fn press(&mut self, at: (i32, i32)) -> Then {
        self.mouse = at;
        self.pressed = at;
        let Some(a) = self.picked else {
            self.drag = Drag::Pick(at);
            return Then::Redraw;
        };
        let bar = self.bar(a);
        if bar.has(at) {
            let hit = (0..BUTTONS.len()).find(|&i| self.button(bar, i).has(at));
            return hit.map_or(Then::Nothing, |i| self.click(BUTTONS[i].0));
        }
        self.finish_text();
        if let Some(on) = self.edges(a, at) {
            self.drag = Drag::Edge(at, a, on);
        } else if !a.has(at) {
            if self.shapes.is_empty() {
                self.picked = None;
                self.drag = Drag::Pick(at);
            }
        } else if let Some(tool) = self.tool {
            let color = COLORS[self.color];
            self.shapes.push(match tool {
                Tool::Box => Shape::Box(Area::between(at, at), color),
                Tool::Arrow => Shape::Arrow(at, at, color),
                Tool::Pen => Shape::Pen(vec![at], color),
                Tool::Text => Shape::Text(at, String::new(), color),
                Tool::Blur => Shape::Blur(Area::between(at, at)),
            });
            if tool == Tool::Text {
                self.typing = true;
            } else {
                self.drag = Drag::Shape(at);
            }
        } else {
            self.drag = Drag::Edge(at, a, [true; 4]);
        }
        Then::Redraw
    }

    pub fn moved(&mut self, at: (i32, i32)) -> Then {
        self.mouse = at;
        match &self.drag {
            Drag::Shape(from) => match self.shapes.last_mut() {
                Some(Shape::Box(a, _) | Shape::Blur(a)) => *a = Area::between(*from, at),
                Some(Shape::Arrow(_, to, _)) => *to = at,
                Some(Shape::Pen(points, _)) => points.push(at),
                _ => {}
            },
            Drag::Edge(from, a, on) => {
                let (mut dx, mut dy) = (at.0 - from.0, at.1 - from.1);
                if on.iter().all(|&o| o) {
                    dx = dx.clamp(-a.x, self.shot.w - a.w - a.x);
                    dy = dy.clamp(-a.y, self.shot.h - a.h - a.y);
                }
                let shift = |on: bool, by: i32| if on { by } else { 0 };
                let mut new = Area::between(
                    (a.x + shift(on[0], dx), a.y + shift(on[1], dy)),
                    (a.x + a.w + shift(on[2], dx), a.y + a.h + shift(on[3], dy)),
                );
                let end = self.to_the_end(at);
                if on[2] && !on[0] && end.0 == self.shot.w {
                    new.w = end.0 - new.x;
                }
                if on[3] && !on[1] && end.1 == self.shot.h {
                    new.h = end.1 - new.y;
                }
                self.picked = Some(new.within(&self.shot.all())).filter(|n| !n.empty()).or(self.picked);
            }
            _ => {}
        }
        Then::Redraw
    }

    pub fn release(&mut self, at: (i32, i32)) -> Then {
        self.moved(at);
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Pick(from) => {
                let drawn = Area::between(from, self.to_the_end(at)).within(&self.shot.all());
                self.picked = if drawn.w > 4 && drawn.h > 4 { Some(drawn) } else { self.target() };
                if self.picked.is_some() { Then::Picked } else { Then::Redraw }
            }
            Drag::Shape(from) => {
                if from == at {
                    self.shapes.pop();
                }
                Then::Redraw
            }
            _ => Then::Redraw,
        }
    }

    fn click(&mut self, button: Button) -> Then {
        self.finish_text();
        match button {
            Button::Tool(t) => self.tool = if self.tool == Some(t) { None } else { Some(t) },
            Button::Color => self.color = (self.color + 1) % COLORS.len(),
            Button::Undo => drop(self.shapes.pop()),
            Button::Save => return Then::Save,
            Button::Copy => return Then::Copy,
            Button::Close => return Then::Close,
        }
        Then::Redraw
    }

    fn finish_text(&mut self) {
        self.typing = false;
        if matches!(self.shapes.last(), Some(Shape::Text(_, s, _)) if s.trim().is_empty()) {
            self.shapes.pop();
        }
    }

    pub fn typed(&mut self, c: char) -> Then {
        if self.typing && let Some(Shape::Text(_, s, _)) = self.shapes.last_mut() {
            match c {
                '\u{8}' => drop(s.pop()),
                '\r' => s.push('\n'),
                '\u{1b}' => self.finish_text(),
                c if !c.is_control() => s.push(c),
                '\u{1}' | '\u{3}' | '\u{13}' => return self.shortcut(c),
                _ => {}
            }
            return Then::Redraw;
        }
        self.shortcut(c)
    }

    fn shortcut(&mut self, c: char) -> Then {
        match c {
            '\u{1b}' => Then::Close,
            '\u{1}' => self.pick_all(),
            _ if self.picked.is_none() => Then::Nothing,
            '\r' | '\u{3}' => self.click(Button::Copy),
            '\u{13}' => self.click(Button::Save),
            '\u{1a}' => self.click(Button::Undo),
            _ => Then::Nothing,
        }
    }

    fn shapes_on(&self, dc: HDC, dx: i32, dy: i32, only: Area) {
        for shape in &self.shapes {
            if let Shape::Blur(a) = shape {
                self.hide(dc, a.within(&only), dx, dy);
                continue;
            }
            let p = Painter::on(dc);
            p.only(only.moved(dx, dy));
            let at = |(x, y): (i32, i32)| (x + dx, y + dy);
            let line = 3.0 * self.scale;
            match shape {
                Shape::Box(a, c) => p.frame(a.moved(dx, dy), *c, line),
                Shape::Arrow(from, to, c) => p.arrow(at(*from), at(*to), *c, line),
                Shape::Pen(points, c) => p.line(&points.iter().map(|&q| at(q)).collect::<Vec<_>>(), *c, line),
                Shape::Text(from, s, c) => p.text(s, FONT, 20.0 * self.scale, at(*from), *c),
                Shape::Blur(_) => {}
            }
        }
    }

    /// Large blocks with rounded-off colors, because small ones let people work the text out again.
    fn hide(&self, dc: HDC, a: Area, dx: i32, dy: i32) {
        let (side, pixels, p) = (self.px(22.0).max(12), self.shot.pixels(), Painter::on(dc));
        for y in (a.y..a.y + a.h).step_by(side as usize) {
            for x in (a.x..a.x + a.w).step_by(side as usize) {
                let block = Area { x, y, w: side, h: side }.within(&a);
                let mut sum = [0u32; 3];
                for row in block.y..block.y + block.h {
                    let from = (row * self.shot.w + block.x) as usize;
                    for c in &pixels[from..from + block.w as usize] {
                        for (i, s) in sum.iter_mut().enumerate() {
                            *s += (c >> (16 - 8 * i)) & 0xff;
                        }
                    }
                }
                let n = (block.w * block.h) as u32;
                let [r, g, b] = sum.map(|s| (s / n) & 0xe0 | 0x10);
                p.fill(block.moved(dx, dy), 0xff000000 | r << 16 | g << 8 | b);
            }
        }
    }

    /// The picked part with everything drawn on it.
    pub fn result(&self) -> Option<Canvas> {
        let a = self.picked?;
        let mut out = Canvas::new(a.w, a.h)?;
        self.shot.copy(a, out.dc, 0, 0);
        self.shapes_on(out.dc, -a.x, -a.y, a);
        for p in out.pixels_mut() {
            *p |= 0xff000000;
        }
        Some(out)
    }

    pub fn paint(&self, dc: HDC) {
        self.dark.copy(self.dark.all(), dc, 0, 0);
        let shown = match (&self.drag, self.picked) {
            (Drag::Pick(from), _) if *from != self.mouse => Some(Area::between(*from, self.to_the_end(self.mouse)).within(&self.shot.all())),
            (_, None) => self.target(),
            (_, picked) => picked,
        };
        let Some(a) = shown else { return };
        self.shot.copy(a, dc, a.x, a.y);
        self.shapes_on(dc, 0, 0, a);
        let p = Painter::on(dc);
        self.paint_caret(&p);
        p.frame(a, ACCENT, 2.0 * self.scale);
        if self.picked.is_none() {
            let size = format!("{} x {}", a.w, a.h);
            let y = if a.y > self.px(26.0) { a.y - self.px(26.0) } else { a.y + self.px(6.0) };
            p.round(Area { x: a.x, y, w: self.px(8.0 * size.len() as f32 + 12.0), h: self.px(22.0) }, self.px(5.0), BAR);
            p.text(&size, FONT, 13.0 * self.scale, (a.x + self.px(5.0), y + self.px(2.0)), INK);
        } else if matches!(self.drag, Drag::None) {
            self.paint_bar(&p, self.bar(a));
        }
    }

    /// Shows where the next letter goes.
    fn paint_caret(&self, p: &Painter) {
        let Some(Shape::Text((x, y), s, c)) = self.shapes.last().filter(|_| self.typing) else { return };
        let size = 20.0 * self.scale;
        let took = |s: &str| p.measure(s, FONT, size);
        let ((mark, high), lines) = (took("|"), s.matches('\n').count());
        // Spaces at the end count only when something comes after them.
        let long = took(&format!("{}|", s.rsplit('\n').next().unwrap_or_default())).0 - mark;
        let down = took(&format!("{}|", "\n".repeat(lines))).1 - high;
        let (x, y) = (x + (size / 6.0 + long) as i32, y + down as i32);
        p.fill(Area { x, y: y + self.px(3.0), w: self.px(2.0), h: high as i32 - self.px(6.0) }, *c);
    }

    fn paint_bar(&self, p: &Painter, bar: Area) {
        p.round(bar, self.px(8.0), BAR);
        for (i, (button, icon, name)) in BUTTONS.iter().enumerate() {
            let b = self.button(bar, i);
            let hot = b.has(self.mouse);
            if matches!(button, Button::Tool(t) if self.tool == Some(*t)) {
                p.round(b, self.px(6.0), ACCENT);
            } else if hot {
                p.round(b, self.px(6.0), 0x30ffffff);
            }
            if *button == Button::Color {
                let d = self.px(16.0);
                p.round(Area { x: b.x + (b.w - d) / 2, y: b.y + (b.h - d) / 2, w: d, h: d }, d / 2 - 1, COLORS[self.color]);
            } else {
                p.text(icon, self.icons, 16.0 * self.scale, (b.x + self.px(7.0), b.y + self.px(10.0)), INK);
            }
            if hot {
                let w = self.px(7.5 * name.len() as f32 + 14.0);
                let y = if bar.y > self.px(30.0) { bar.y - self.px(28.0) } else { bar.y + bar.h + self.px(4.0) };
                let x = b.x.min(self.shot.w - w);
                p.round(Area { x, y, w, h: self.px(24.0) }, self.px(5.0), BAR);
                p.text(name, FONT, 13.0 * self.scale, (x + self.px(5.0), y + self.px(3.0)), INK);
            }
        }
    }
}
