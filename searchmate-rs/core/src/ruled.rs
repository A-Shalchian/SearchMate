//! Finds tables and drawings on a page by the lines it draws.

use crate::letters::View;
use crate::written::{self, Sheet};
use pdf_extract::{Document, Object};

/// Thinner than this is a line, in points.
const THIN: f64 = 2.5;
const NEAR: f64 = 3.0;
const MOST_LINES: usize = 4000;
const MOST_SHAPES: usize = 3000;
/// This many curves or slanted lines together are a drawing.
const CURVES: usize = 8;
const LEAST_DRAWING: f64 = 30.0;
const WHOLE_PAGE: f64 = 0.85;

/// Left, top, right and bottom, in points from the left top corner of the shown page.
pub type Area = [f64; 4];

pub struct Table {
    pub xs: Vec<f64>,
    pub ys: Vec<f64>,
    /// Where a line is really drawn, for each cell: on its right and under it.
    right: Vec<bool>,
    under: Vec<bool>,
}

impl Table {
    pub fn area(&self) -> Area {
        [self.xs[0], self.ys[0], self.xs[self.columns()], self.ys[self.rows()]]
    }

    pub fn rows(&self) -> usize {
        self.ys.len() - 1
    }

    pub fn columns(&self) -> usize {
        self.xs.len() - 1
    }

    /// The first cell of the joined cells that a point is in.
    pub fn cell(&self, x: f64, y: f64) -> Option<(usize, usize)> {
        let [left, top, right, bottom] = self.area();
        if x < left || x > right || y < top || y > bottom {
            return None;
        }
        let mut row = self.ys.partition_point(|v| *v <= y).clamp(1, self.rows()) - 1;
        let mut column = self.xs.partition_point(|v| *v <= x).clamp(1, self.columns()) - 1;
        while column > 0 && !self.right[row * self.columns() + column - 1] {
            column -= 1;
        }
        while row > 0 && !self.under[(row - 1) * self.columns() + column] {
            row -= 1;
        }
        Some((row, column))
    }

    /// How many columns a cell goes over.
    pub fn wide(&self, row: usize, column: usize) -> usize {
        1 + (column..self.columns() - 1).take_while(|c| !self.right[row * self.columns() + c]).count()
    }

    fn is_crossed(&self, fill: &Area) -> bool {
        let (left, top, right, bottom) = (fill[0] + NEAR, fill[1] + NEAR, fill[2] - NEAR, fill[3] - NEAR);
        let Some((_, column)) = self.cell((left + right) / 2.0, (top + bottom) / 2.0) else { return false };
        left < right && (1..self.rows()).any(|row| top < self.ys[row] && self.ys[row] < bottom && self.under[(row - 1) * self.columns() + column])
    }

    pub fn goes_on_under(&self, row: usize, column: usize) -> bool {
        row + 1 < self.rows() && !self.under[row * self.columns() + column]
    }
}

pub struct Found {
    pub tables: Vec<Table>,
    pub drawings: Vec<Area>,
    pub fills: Vec<(Area, [f64; 3])>,
}

struct Shape {
    area: Area,
    curves: usize,
}

fn touch(a: &Area, b: &Area, by: f64) -> bool {
    a[0] <= b[2] + by && b[0] <= a[2] + by && a[1] <= b[3] + by && b[1] <= a[3] + by
}

fn join(a: &Area, b: &Area) -> Area {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

fn around(points: &[(f64, f64)]) -> Area {
    points.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |a, p| join(&a, &[p.0, p.1, p.0, p.1]))
}

pub type Matrix = [f64; 6];

pub fn follow_matrix(now: Matrix, step: &[Object], doc: &Document) -> Matrix {
    match written::numbers(doc, Some(&Object::Array(step.to_vec())))[..] {
        [a, b, c, d, e, f] => {
            let [g, h, i, j, k, l] = now;
            [a * g + b * i, a * h + b * j, c * g + d * i, c * h + d * j, e * g + f * i + k, e * h + f * j + l]
        }
        _ => now,
    }
}

/// Shapes that go through one of the `apart` areas are not a drawing but something behind the text, like a watermark.
pub fn find(doc: &Document, sheet: &Sheet, view: &View, apart: &[Area]) -> Found {
    let (wide, high) = view.size();
    let mut now: (Matrix, [f64; 3]) = ([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], [0.0; 3]);
    let mut kept = Vec::new();
    let mut path: Vec<(Vec<(f64, f64)>, usize)> = Vec::new();
    let (mut lines, mut shapes, mut fills): (Vec<Area>, Vec<Shape>, _) = (Vec::new(), Vec::new(), Vec::new());
    for step in &sheet.steps {
        let n: Vec<f64> = step.operands.iter().filter_map(|v| v.as_float().ok()).map(|v| v as f64).collect();
        let m = now.0;
        let at = |x: f64, y: f64| {
            let (u, v) = view.place(m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
            (u * wide, v * high)
        };
        match step.operator.as_str() {
            "q" => kept.push(now),
            "Q" => now = kept.pop().unwrap_or(now),
            "cm" => now.0 = follow_matrix(m, &step.operands, doc),
            "g" | "rg" | "k" | "sc" | "scn" | "cs" => now.1 = written::color(&n),
            "m" if n.len() == 2 => path.push((vec![at(n[0], n[1])], 0)),
            "l" if n.len() == 2 => {
                if let Some((points, curves)) = path.last_mut() {
                    let (from, to) = (points[points.len() - 1], at(n[0], n[1]));
                    *curves += ((from.0 - to.0).abs() > THIN && (from.1 - to.1).abs() > THIN) as usize;
                    points.push(to);
                }
            }
            "c" | "v" | "y" if n.len() >= 4 => {
                if let Some((points, curves)) = path.last_mut() {
                    *curves += 1;
                    points.extend(n.chunks_exact(2).map(|p| at(p[0], p[1])));
                }
            }
            "h" => {
                if let Some((points, _)) = path.last_mut() {
                    points.push(points[0]);
                }
            }
            "re" if n.len() == 4 => {
                let (x, y, w, h) = (n[0], n[1], n[2], n[3]);
                path.push((vec![at(x, y), at(x + w, y), at(x + w, y + h), at(x, y + h), at(x, y)], 0));
            }
            "n" => path.clear(),
            "S" | "s" | "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" => {
                let filled = !matches!(step.operator.as_str(), "S" | "s");
                for (points, curves) in path.drain(..) {
                    let area = around(&points);
                    let (w, h) = (area[2] - area[0], area[3] - area[1]);
                    if w * h > wide * high * WHOLE_PAGE || w < 0.0 {
                        continue;
                    }
                    if w <= THIN || h <= THIN {
                        lines.push(area);
                    } else if curves == 0 {
                        if filled {
                            fills.push((area, now.1));
                        }
                        // A box drawn as an outline is four lines.
                        if step.operator != "f" && step.operator != "F" && step.operator != "f*" {
                            lines.extend(points.windows(2).map(around).filter(|a| a[2] - a[0] <= THIN || a[3] - a[1] <= THIN));
                        }
                    }
                    if shapes.len() < MOST_SHAPES && !(curves > 0 && apart.iter().any(|a| touch(a, &area, -1.0))) {
                        shapes.push(Shape { area, curves });
                    }
                }
            }
            _ => {}
        }
    }
    lines.truncate(MOST_LINES);
    let mut tables = tables(&lines, &fills);
    shapes.retain(|s| !tables.iter().any(|t| s.curves == 0 && touch(&s.area, &t.area(), 1.0)));
    let drawings = groups(shapes.iter().map(|s| s.area).collect(), 6.0)
        .into_iter()
        .filter(|(area, members)| {
            let curves: usize = members.iter().map(|i| shapes[*i].curves).sum();
            curves >= CURVES && area[2] - area[0] > LEAST_DRAWING && area[3] - area[1] > LEAST_DRAWING
        })
        .map(|(area, _)| area);
    let mut drawings: Vec<Area> = drawings.collect();
    // In a chart the bars stand in front of the lines.
    drawings.extend(tables.iter().filter(|t| fills.iter().filter(|f| t.is_crossed(&f.0)).count() > 2).map(Table::area));
    // The lines behind a chart look like a table.
    tables.retain(|t| {
        let t = t.area();
        let chart = drawings.iter_mut().find(|d| {
            let shared = (d[2].min(t[2]) - d[0].max(t[0])).max(0.0) * (d[3].min(t[3]) - d[1].max(t[1])).max(0.0);
            shared * 4.0 > (t[2] - t[0]) * (t[3] - t[1])
        });
        chart.map(|d| *d = join(d, &t)).is_none()
    });
    let mut drawings: Vec<Area> = groups(drawings, 0.0).into_iter().map(|g| g.0).collect();
    drawings.iter_mut().for_each(|d| *d = [d[0].max(0.0), d[1].max(0.0), d[2].min(wide), d[3].min(high)]);
    Found { tables, drawings, fills }
}

/// Puts everything that touches together.
fn groups(areas: Vec<Area>, by: f64) -> Vec<(Area, Vec<usize>)> {
    let mut out: Vec<(Area, Vec<usize>)> = Vec::new();
    for (i, area) in areas.into_iter().enumerate() {
        let mut new = (area, vec![i]);
        while let Some(at) = out.iter().position(|g| touch(&g.0, &new.0, by)) {
            let old = out.swap_remove(at);
            new.0 = join(&new.0, &old.0);
            new.1.extend(old.1);
        }
        out.push(new);
    }
    out
}

fn steps(mut values: Vec<f64>) -> Vec<f64> {
    values.sort_by(f64::total_cmp);
    values.dedup_by(|b, a| *b - *a < NEAR * 1.5);
    values
}

fn tables(lines: &[Area], fills: &[(Area, [f64; 3])]) -> Vec<Table> {
    let grown = |(_, members): (Area, Vec<usize>)| {
        let mut lines: Vec<Area> = members.iter().map(|i| lines[*i]).collect();
        let mut found = table(&lines)?;
        // Some tables have colored cells without lines at their sides.
        for _ in 0..3 {
            let all = found.area();
            let beside = |f: &Area| {
                let (x, y) = ((f[0] + f[2]) / 2.0, (f[1] + f[3]) / 2.0);
                let inside = x > all[0] && x < all[2] && y > all[1] && y < all[3];
                let fits = f[2] - f[0] <= all[2] - all[0] + NEAR || f[3] - f[1] <= all[3] - all[1] + NEAR;
                !inside && fits && f[2] - f[0] > NEAR * 2.0 && f[3] - f[1] > NEAR * 2.0 && touch(f, &all, NEAR)
            };
            let more: Vec<Area> = fills.iter().map(|f| f.0).filter(beside).collect();
            if more.is_empty() {
                break;
            }
            // Colors can end in the middle of a cell, so an edge counts only where the table has one, or outside of it.
            let real = |v: f64, known: &[f64]| v < known[0] || v > known[known.len() - 1] || known.iter().any(|k| (k - v).abs() < NEAR);
            for f in more {
                lines.extend([f[1], f[3]].into_iter().filter(|y| real(*y, &found.ys)).map(|y| [f[0], y, f[2], y]));
                lines.extend([f[0], f[2]].into_iter().filter(|x| real(*x, &found.xs)).map(|x| [x, f[1], x, f[3]]));
            }
            found = table(&lines)?;
        }
        Some(found)
    };
    let mut out: Vec<Table> = groups(lines.to_vec(), NEAR).into_iter().filter_map(grown).collect();
    out.sort_by(|a, b| a.ys[0].total_cmp(&b.ys[0]));
    out
}

fn table(lines: &[Area]) -> Option<Table> {
    let flat = |a: &&Area| a[2] - a[0] > a[3] - a[1];
    let across: Vec<&Area> = lines.iter().filter(flat).collect();
    let down: Vec<&Area> = lines.iter().filter(|a| !flat(a)).collect();
    let xs = steps(down.iter().filter(|a| a[3] - a[1] > NEAR).map(|a| (a[0] + a[2]) / 2.0).collect());
    let ys = steps(across.iter().filter(|a| a[2] - a[0] > NEAR).map(|a| (a[1] + a[3]) / 2.0).collect());
    let (rows, columns) = (ys.len().checked_sub(1)?, xs.len().checked_sub(1)?);
    if rows == 0 || columns == 0 || rows * columns < 2 || rows * columns > 5000 {
        return None;
    }
    let (mut right, mut under) = (Vec::new(), Vec::new());
    for row in 0..rows {
        for column in 0..columns {
            let (x, y) = ((xs[column] + xs[column + 1]) / 2.0, (ys[row] + ys[row + 1]) / 2.0);
            let is = |a: &&&Area, x: f64, y: f64| a[0] - NEAR <= x && x <= a[2] + NEAR && a[1] - NEAR <= y && y <= a[3] + NEAR;
            right.push(down.iter().any(|a| is(&a, xs[column + 1], y)));
            under.push(across.iter().any(|a| is(&a, x, ys[row + 1])));
        }
    }
    // Lines around nothing but one box are a frame.
    let inner = (0..rows * columns).any(|i| i % columns + 1 < columns && right[i] || i / columns + 1 < rows && under[i]);
    inner.then_some(Table { xs, ys, right, under })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_cells_and_joined_cells() {
        let across = |y: f64, from: f64| [from, y, 300.0, y + 0.5];
        let down = |x: f64, from: f64| [x, from, x + 0.5, 100.0];
        // Two rows and three columns. The first row's last two cells are one, and the first column's cells too.
        let lines = [across(0.0, 0.0), across(50.0, 100.0), across(100.0, 0.0), down(0.0, 0.0), down(100.0, 0.0), down(200.0, 50.0), down(300.0, 0.0)];
        let found = tables(&lines, &[]);
        assert_eq!(found.len(), 1);
        let t = &found[0];
        assert_eq!((t.rows(), t.columns()), (2, 3));
        assert_eq!([t.cell(50.0, 75.0), t.cell(250.0, 20.0), t.cell(250.0, 75.0), t.cell(350.0, 75.0)], [Some((0, 0)), Some((0, 1)), Some((1, 2)), None]);
        assert_eq!((t.wide(0, 1), t.wide(1, 1), t.goes_on_under(0, 0), t.goes_on_under(0, 1)), (2, 1, true, false));
        assert!(tables(&lines[..3], &[]).is_empty());
        assert!(tables(&[across(0.0, 0.0), across(100.0, 0.0), down(0.0, 0.0), down(300.0, 0.0)], &[]).is_empty());
        let side = |top: f64, bottom: f64| ([300.0, top, 400.0, bottom], [0.5; 3]);
        let wider = &tables(&lines, &[side(0.0, 50.0), side(50.0, 100.0)])[0];
        assert_eq!((wider.rows(), wider.columns(), wider.cell(350.0, 75.0), wider.goes_on_under(0, 3)), (2, 4, Some((1, 3)), false));
    }
}
