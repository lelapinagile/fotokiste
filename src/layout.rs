// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Arranges photos in full-width rows ("river"), grouped by month.

use crate::library::Photo;
use chrono::{DateTime, Datelike};
use std::ops::Range;
use std::sync::Arc;

pub const GAP: f32 = 4.0;
pub const HEAD: f32 = 52.0;

pub struct Row {
    pub y: f32,
    pub h: f32,
    /// Photos in this row; for a month title, all photos of the month.
    pub items: Range<usize>,
    pub title: Option<(i32, u32)>,
}

#[derive(Default)]
pub struct Layout {
    pub rows: Vec<Row>,
    /// (x, width) per photo
    pub cells: Vec<(f32, f32)>,
    pub height: f32,
}

pub fn month(p: &Photo) -> (i32, u32) {
    let d = DateTime::from_timestamp(p.taken, 0).unwrap_or_default();
    (d.year(), d.month())
}

/// Very wide or tall pictures are cropped in the grid.
pub fn shown_aspect(p: &Photo) -> f32 {
    p.aspect().clamp(0.5, 2.6)
}

impl Layout {
    pub fn new(photos: &[Arc<Photo>], width: f32, target: f32) -> Self {
        let mut l = Self {
            cells: Vec::with_capacity(photos.len()),
            ..Default::default()
        };
        let mut start = 0;
        while start < photos.len() {
            let m = month(&photos[start]);
            let len = photos[start..]
                .iter()
                .position(|p| month(p) != m)
                .unwrap_or(photos.len() - start);
            l.rows.push(Row {
                y: l.height,
                h: HEAD,
                items: start..start + len,
                title: Some(m),
            });
            l.height += HEAD;
            let mut first = start;
            let mut sum = 0.0;
            for i in start..start + len {
                let a = shown_aspect(&photos[i]);
                let room = |n: usize| width - GAP * (n - 1) as f32;
                let n = i - first + 1;
                // Close the row with or without this photo, whichever is
                // nearer to the wanted height.
                if (sum + a) * target >= room(n) {
                    let with = room(n) / (sum + a);
                    let without = if n > 1 { room(n - 1) / sum } else { f32::MAX };
                    if target / with <= without / target {
                        l.push_row(photos, first..i + 1, with.min(target * 1.6));
                        (first, sum) = (i + 1, 0.0);
                    } else {
                        l.push_row(photos, first..i, without);
                        (first, sum) = (i, a);
                    }
                } else {
                    sum += a;
                }
            }
            if first < start + len {
                let n = start + len - first;
                let room = width - GAP * (n - 1) as f32;
                l.push_row(photos, first..start + len, target.min(room / sum));
            }
            start += len;
        }
        l.height += 24.0;
        l
    }

    fn push_row(&mut self, photos: &[Arc<Photo>], items: Range<usize>, h: f32) {
        let mut x = 0.0;
        for p in &photos[items.clone()] {
            let w = shown_aspect(p) * h;
            self.cells.push((x, w));
            x += w + GAP;
        }
        self.rows.push(Row {
            y: self.height,
            h,
            items,
            title: None,
        });
        self.height += h + GAP;
    }

    /// Rows touching the vertical range.
    pub fn visible(&self, from: f32, to: f32) -> Range<usize> {
        let a = self.rows.partition_point(|r| r.y + r.h < from);
        let b = self.rows.partition_point(|r| r.y < to);
        a..b.max(a)
    }

    pub fn row_of(&self, item: usize) -> Option<&Row> {
        let i = self
            .rows
            .partition_point(|r| r.items.end <= item || r.title.is_some() && r.items.start <= item);
        self.rows[i.min(self.rows.len())..]
            .iter()
            .find(|r| r.title.is_none() && r.items.contains(&item))
            .or_else(|| {
                self.rows
                    .iter()
                    .find(|r| r.title.is_none() && r.items.contains(&item))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_fill_the_width_and_cover_everything() {
        let photos: Vec<_> = (0..1000u32)
            .map(|i| {
                Arc::new(Photo {
                    path: format!("{i}").into(),
                    size: 0,
                    mtime: 0,
                    taken: 1_700_000_000 - i as i64 * 20_000,
                    guessed: false,
                    w: [4000, 3000, 9000, 500][i as usize % 4],
                    h: [3000, 4000, 900, 5000][i as usize % 4],
                    cloud: false,
                    gps: None,
                    video: 0,
                    facts: 0,
                })
            })
            .collect();
        for width in [300.0, 900.0, 2500.0] {
            let l = Layout::new(&photos, width, 190.0);
            assert_eq!(l.cells.len(), photos.len());
            let mut next = 0;
            for r in l.rows.iter().filter(|r| r.title.is_none()) {
                assert_eq!(r.items.start, next);
                next = r.items.end;
                let (x, w) = l.cells[r.items.end - 1];
                assert!(x + w <= width + 0.5, "{x} {w} {width}");
            }
            assert_eq!(next, photos.len());
            for i in [0, 1, 500, 999] {
                assert!(l.row_of(i).unwrap().items.contains(&i));
            }
        }
    }
}
