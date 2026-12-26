//! The surfaces that are displayed: the terrain up to a round border, and a wall below it.
//!
//! The terrain on its own is infinitely thin. Wherever its border is higher than what is
//! behind it, one would see it from below. With the wall, it looks like a solid model. The
//! wall also surrounds areas without data. Where there are [surroundings](crate::surroundings),
//! only small parts of the wall are visible, in gaps between them and the terrain.
//!
//! The viewer (`viewer/viewer.js`) creates exactly the same triangles.

use crate::terrain::Patch;

/// How far the wall reaches below the lowest point, as a multiple of the radius.
const BASE_HEIGHT: f32 = 0.02;

/// Triangles between points. Their corners are in counterclockwise order when looking at
/// them from the outside. All others are hidden, as there are no gaps.
#[derive(Debug, Clone, PartialEq)]
pub struct Mesh {
    /// Metres to the east and north of the center, and above sea level. The first ones are
    /// the grid of the patch, where the altitude is NaN if there is no data.
    pub points: Vec<[f32; 3]>,
    /// The corners of the triangles which make up the terrain.
    pub terrain: Vec<[u32; 3]>,
    /// The same for the wall.
    pub wall: Vec<[u32; 3]>,
    /// The altitude at which the wall ends.
    pub bottom: f32,
    /// The altitude of the highest point.
    pub top: f32,
    /// The radius of the patch in metres.
    pub radius: f32,
    /// The radius up to which the terrain is displayed. It is slightly smaller than the
    /// circle with data, so that there are complete grid cells everywhere along the border.
    pub border: f32,
}

impl Mesh {
    pub fn new(patch: &Patch) -> Self {
        let size = patch.grid;
        let radius = patch.area.radius as f32;
        let points = patch.heights.iter().enumerate().map(|(index, height)| {
            let (x, y) = patch.position(index / size, index % size);
            [x, y, *height]
        });
        // `min` and `max` ignore NaN
        let heights = || patch.heights.iter().copied();
        let lowest = heights().fold(f32::INFINITY, f32::min);
        let mut mesh = Self {
            points: points.collect(),
            terrain: Vec::with_capacity(2 * size * size),
            wall: vec![],
            bottom: lowest - BASE_HEIGHT * radius,
            top: heights().fold(f32::NEG_INFINITY, f32::max),
            radius,
            border: radius * (1.0 - 3.0 / size as f32),
        };
        // every cell of the grid consists of two triangles
        for row in 1..size {
            for column in 1..size {
                let south_east = row * size + column;
                let north_east = south_east - size;
                let [south_west, north_west] = [south_east - 1, north_east - 1];
                mesh.add_triangle(
                    patch,
                    [north_west, south_west, north_east],
                    [south_west - 1, south_east, north_east.wrapping_sub(size)],
                );
                mesh.add_triangle(
                    patch,
                    [north_east, south_west, south_east],
                    [north_west, south_west + size, north_east + 1],
                );
            }
        }
        mesh
    }

    /// Adds the part of a triangle that is within the border, and a wall along all of its
    /// edges where the terrain ends.
    ///
    /// `neighbors` are the points on the other side of the edges, starting with the one
    /// between the first two corners.
    fn add_triangle(&mut self, patch: &Patch, corners: [usize; 3], neighbors: [usize; 3]) {
        let heights = &patch.heights;
        let has_data = |index: usize| heights.get(index).is_some_and(|height| height.is_finite());
        let is_visible = corners.map(|index| is_within_border(index, patch.grid));
        let visible_count = is_visible.iter().filter(|visible| **visible).count();
        if visible_count == 0 || !corners.into_iter().all(has_data) {
            return;
        }

        for (start, neighbor) in neighbors.into_iter().enumerate() {
            let end = (start + 1) % 3;
            if !has_data(neighbor) && (is_visible[start] || is_visible[end]) {
                let [a, b] = [start, end].map(|corner| match is_visible[corner] {
                    true => corners[corner] as u32,
                    false => self.cut(corners[start], corners[end]),
                });
                self.add_wall(a, b);
            }
        }

        if visible_count == 3 {
            self.terrain.push(corners.map(|index| index as u32));
            return;
        }
        // One of the corners is alone on its side of the border.
        let is_alone = |corner: &usize| is_visible[*corner] == (visible_count == 1);
        let alone = (0..3).find(is_alone).unwrap_or(0);
        let [a, b, c] = [0, 1, 2].map(|offset| corners[(alone + offset) % 3]);
        let [ab, ac] = [self.cut(a, b), self.cut(a, c)];
        let [a, b, c] = [a, b, c].map(|index| index as u32);
        if visible_count == 1 {
            self.terrain.push([a, ab, ac]);
            self.add_wall(ab, ac);
        } else {
            self.terrain.extend([[ab, b, c], [ab, c, ac]]);
            self.add_wall(ac, ab);
        }
    }

    /// Adds the point at which the edge between two others crosses the border.
    fn cut(&mut self, a: usize, b: usize) -> u32 {
        // Always in the same order, to get exactly the same point for the triangles on both
        // sides of the edge.
        let [start, end] = [a.min(b), a.max(b)].map(|index| self.points[index]);
        let distance = |[x, y, _]: [f32; 3]| (x * x + y * y).sqrt();
        let t = (self.border - distance(start)) / (distance(end) - distance(start));
        self.add_point([0, 1, 2].map(|axis| start[axis] + t * (end[axis] - start[axis])))
    }

    /// Adds a wall below the line between two points, with the terrain on its left side.
    fn add_wall(&mut self, a: u32, b: u32) {
        let [below_a, below_b] = [a, b].map(|index| {
            let [x, y, _] = self.points[index as usize];
            self.add_point([x, y, self.bottom])
        });
        self.wall.extend([[a, below_a, b], [b, below_a, below_b]]);
    }

    fn add_point(&mut self, point: [f32; 3]) -> u32 {
        self.points.push(point);
        self.points.len() as u32 - 1
    }
}

/// Whether a point of the grid is displayed. Uses integers to get the same result in the
/// viewer.
fn is_within_border(index: usize, size: usize) -> bool {
    let distance = |index: usize| 2 * index as i64 + 1 - size as i64;
    let (x, y) = (distance(index % size), distance(index / size));
    x * x + y * y < (size as i64 - 3).pow(2)
}

#[cfg(test)]
mod test {
    use super::*;
    use std::collections::HashMap;
    use std::f32::consts::PI;

    fn mesh(grid: usize, height: impl Fn(f32, f32) -> f32) -> Mesh {
        Mesh::new(&Patch::synthetic(5000, grid, 1, height, |_, _| [0; 3]))
    }

    /// Rises towards north and east.
    fn slope(x: f32, y: f32) -> f32 {
        1500.0 + 0.1 * x + 0.05 * y
    }

    /// Checks that there are no gaps, and that all triangles face the outside. In this case,
    /// every edge belongs to two triangles, which go along it in opposite directions. The
    /// only exception is the bottom, which is open.
    fn assert_closed(mesh: &Mesh) {
        // there can be several points in the same place
        let position = |index: u32| mesh.points[index as usize].map(f32::to_bits);
        let mut edges = HashMap::new();
        for triangle in mesh.terrain.iter().chain(&mesh.wall) {
            for corner in 0..3 {
                let ends = [triangle[corner], triangle[(corner + 1) % 3]];
                assert!(ends.iter().all(|i| mesh.points[*i as usize][2].is_finite()));
                let [start, end] = ends.map(position);
                *edges.entry([start, end]).or_insert(0) += 1;
                *edges.entry([end, start]).or_insert(0) -= 1;
            }
        }
        for (edge, count) in edges {
            let is_at_bottom = edge.iter().all(|[_, _, z]| *z == mesh.bottom.to_bits());
            assert!(is_at_bottom || count == 0, "there is a gap at {edge:?}");
        }
    }

    /// Length of the upper edge of the wall.
    fn length(mesh: &Mesh) -> f32 {
        let quads = mesh.wall.as_chunks::<2>().0.iter();
        quads
            .map(|[[a, _, b], _]| {
                let [a, b] = [a, b].map(|index| mesh.points[*index as usize]);
                (a[0] - b[0]).hypot(a[1] - b[1])
            })
            .sum()
    }

    #[test]
    fn wall_follows_the_border() {
        let mesh = mesh(100, slope);
        assert_closed(&mesh);
        assert_eq!(mesh.border, 4850.0);
        assert!((length(&mesh) / (2.0 * PI * mesh.border) - 1.0).abs() < 1e-3);
        for index in mesh.wall.as_flattened() {
            let [x, y, z] = mesh.points[*index as usize];
            // the border is a straight line within a cell, which has a width of 100 m
            assert!((x.hypot(y) - mesh.border).abs() < 1.0);
            assert!(z == mesh.bottom || (z - slope(x, y)).abs() < 0.1);
        }
        // the terrain fills everything inside of it
        let area = |[a, b, c]: &[u32; 3]| {
            let [a, b, c] = [a, b, c].map(|index| mesh.points[*index as usize]);
            ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])) / 2.0
        };
        let areas = || mesh.terrain.iter().map(area);
        assert!(areas().all(|area| area >= 0.0));
        let expected = PI * mesh.border * mesh.border;
        assert!((areas().sum::<f32>() / expected - 1.0).abs() < 1e-3);
        // the lowest point is somewhere along the edge of the data
        assert!((mesh.bottom - (1500.0 - 5000.0 * 0.1f32.hypot(0.05) - 100.0)).abs() < 10.0);
    }

    #[test]
    fn wall_surrounds_missing_data() {
        let is_missing = |x: f32, _| (1000.0..2000.0).contains(&x);
        let height = |x: f32, y: f32| match is_missing(x, y) {
            true => f32::NAN,
            false => slope(x, y),
        };
        let mesh = mesh(101, height);
        assert_closed(&mesh);
        // both sides of the gap, and the border without the part in between
        let border = mesh.border;
        let half_width = |x: f32| (border * border - x * x).sqrt();
        let arc = 2.0 * border * ((2000.0 / border).asin() - (1000.0 / border).asin());
        let expected = 2.0 * PI * border - arc + 2.0 * (half_width(1000.0) + half_width(2000.0));
        assert!((length(&mesh) / expected - 1.0).abs() < 0.01);
    }

    #[test]
    fn there_are_no_gaps_with_scattered_data() {
        for (grid, share) in [(10, 0.1), (31, 0.02), (60, 0.1), (60, 0.5), (60, 0.9)] {
            let height = |x: f32, y: f32| {
                let noise = (x * 12.9898 + y * 78.233).sin() * 43758.547;
                match noise.rem_euclid(1.0) < share {
                    true => f32::NAN,
                    false => slope(x, y) + noise.rem_euclid(1.0) * 500.0,
                }
            };
            let mesh = mesh(grid, height);
            assert_closed(&mesh);
            assert!(!mesh.wall.is_empty());
        }
    }

    #[test]
    fn grid_can_be_tiny() {
        for grid in 1..10 {
            let mesh = mesh(grid, slope);
            assert_closed(&mesh);
            assert_eq!(mesh.terrain.is_empty(), grid < 5, "{grid}");
        }
    }
}
