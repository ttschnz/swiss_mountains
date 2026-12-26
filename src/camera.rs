//! The camera that is used to look at the terrain.
//!
//! The viewer (`viewer/viewer.js`) contains the same calculation, so that a rendered
//! picture and the first frame of the viewer look the same.

use crate::terrain::Patch;

/// How far the camera is away from the center, as a multiple of the radius.
const DISTANCE: f32 = 1.8;
/// Angle at which the camera looks down, in degrees.
const ELEVATION: f32 = 10.0;
/// Part of the picture that is filled by the terrain at its widest point.
const FILL: f32 = 0.96;

/// A camera that turns around the center of the terrain and always looks at it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Orbit {
    /// Distance from the center in metres.
    distance: f32,
    /// Altitude of the point the camera looks at.
    target: f32,
    /// Sine and cosine of the angle at which the camera looks down.
    elevation: (f32, f32),
    /// Half of the visible width and height at a distance of 1.
    extent: (f32, f32),
    /// Vertical position of the center of the picture at a distance of 1. Moves the
    /// picture without changing the perspective.
    shift: f32,
}

impl Orbit {
    /// Chooses the section such that the terrain fills a picture of the given aspect
    /// ratio (width / height), and nothing is cut off while turning.
    pub fn new(patch: &Patch, aspect: f32) -> Self {
        let distance = DISTANCE * patch.area.radius as f32;
        let elevation = ELEVATION.to_radians().sin_cos();
        let (lowest, highest) = patch
            .heights
            .iter()
            .filter(|height| height.is_finite())
            .fold((f32::MAX, f32::MIN), |(lowest, highest), height| {
                (lowest.min(*height), highest.max(*height))
            });
        let target = (lowest + highest) / 2.0;

        // While turning, every point moves on a circle around the center. Find the
        // largest values it reaches on the way.
        let (sin, cos) = elevation;
        let (mut width, mut bottom, mut top) = (0.0f32, f32::MAX, f32::MIN);
        for (index, height) in patch.heights.iter().enumerate() {
            if !height.is_finite() {
                continue;
            }
            let (x, y) = patch.position(index / patch.grid, index % patch.grid);
            let radius = (x * x + y * y).sqrt();
            let height = height - target;
            let depth = distance - height * sin;
            width = width.max(radius / (depth * depth - (radius * cos).powi(2)).sqrt());
            // behind and in front of the center
            for radius in [radius, -radius] {
                let y = (height * cos + radius * sin) / (depth + radius * cos);
                bottom = bottom.min(y);
                top = top.max(y);
            }
        }
        let half_width = width.max((top - bottom) / 2.0 * aspect) / FILL;
        Self {
            distance,
            target,
            elevation,
            extent: (half_width, half_width / aspect),
            shift: (top + bottom) / 2.0,
        }
    }

    /// The view towards a compass direction in degrees: 0 is north, 90 is east.
    pub fn facing(&self, heading: f32) -> View {
        let (sin_heading, cos_heading) = heading.to_radians().sin_cos();
        let (sin, cos) = self.elevation;
        View {
            orbit: *self,
            right: [cos_heading, -sin_heading, 0.0],
            up: [sin_heading * sin, cos_heading * sin, cos],
            forward: [sin_heading * cos, cos_heading * cos, -sin],
        }
    }
}

/// A camera facing in a certain direction.
#[derive(Debug, Clone, Copy)]
pub struct View {
    orbit: Orbit,
    right: [f32; 3],
    up: [f32; 3],
    forward: [f32; 3],
}

impl View {
    /// Returns the position of a point in the picture and its distance.
    ///
    /// The visible range is from -1 (left, bottom) to 1 (right, top).
    pub fn project(&self, [x, y, z]: [f32; 3]) -> [f32; 3] {
        let point = [x, y, z - self.orbit.target];
        let dot = |axis: [f32; 3]| axis[0] * point[0] + axis[1] * point[1] + axis[2] * point[2];
        let depth = dot(self.forward) + self.orbit.distance;
        let (half_width, half_height) = self.orbit.extent;
        [
            dot(self.right) / depth / half_width,
            (dot(self.up) / depth - self.orbit.shift) / half_height,
            depth,
        ]
    }
}

#[cfg(test)]
mod test {
    use super::*;

    /// A cone with a small second summit in the north east.
    fn patch() -> Patch {
        let height = |x: f32, y: f32| {
            let cone = 2500.0 - 0.4 * x.hypot(y);
            let summit = 1500.0 - (x - 2000.0).hypot(y - 2000.0);
            cone.max(summit)
        };
        Patch::synthetic(5000, 101, 1, height, |_, _| [0; 3])
    }

    #[test]
    fn picture_is_not_mirrored() {
        let orbit = Orbit::new(&patch(), 1.5);
        let (north, east) = ([0.0, 3000.0, 1000.0], [3000.0, 0.0, 1000.0]);
        let south = [0.0, -3000.0, 1000.0];

        // towards north: east is on the right, and north is far away
        let view = orbit.facing(0.0);
        assert!(view.project(east)[0] > 0.1);
        assert!(view.project(north)[2] > view.project(south)[2]);
        assert!(view.project(north)[0].abs() < 1e-3);

        // towards west (standing in the east): north is on the right
        let view = orbit.facing(270.0);
        assert!(view.project(north)[0] > 0.1);
        assert!(view.project(south)[0] < -0.1);
        assert!(view.project(east)[2] < view.project(north)[2]);
    }

    #[test]
    fn higher_points_are_further_up() {
        let view = Orbit::new(&patch(), 1.5).facing(123.0);
        assert!(view.project([0.0, 0.0, 2500.0])[1] > view.project([0.0, 0.0, 500.0])[1]);
    }

    #[test]
    fn terrain_fits_exactly() {
        let patch = patch();
        for aspect in [0.5, 1.0, 1.6, 4.0, 10.0] {
            let orbit = Orbit::new(&patch, aspect);
            let (mut x_max, mut y_min, mut y_max) = (0.0f32, f32::MAX, f32::MIN);
            for heading in 0..360 {
                let view = orbit.facing(heading as f32);
                for (index, height) in patch.heights.iter().enumerate() {
                    if height.is_finite() {
                        let (x, y) = patch.position(index / patch.grid, index % patch.grid);
                        let [x, y, depth] = view.project([x, y, *height]);
                        assert!(depth > 0.0);
                        x_max = x_max.max(x.abs());
                        y_min = y_min.min(y);
                        y_max = y_max.max(y);
                    }
                }
            }
            assert!(x_max < 0.961 && y_max < 0.961, "{aspect}: {x_max} {y_max}");
            assert!((x_max.max(y_max) - 0.96).abs() < 0.005, "{aspect}");
            assert!((y_min + y_max).abs() < 0.005, "{aspect}: {y_min} {y_max}");
        }
    }
}
