//! The camera that is used to look at the terrain.
//!
//! The viewer (`viewer/viewer.js`) contains the same calculation, so that a rendered
//! picture and the first frame of the viewer look the same.

use crate::mesh::Mesh;

/// How far the camera is away from the center, as a multiple of the radius.
const DISTANCE: f32 = 1.8;
/// Angle at which the camera looks down, in degrees.
const ELEVATION: f32 = 10.0;
/// Part of the picture that is filled by the terrain at its widest point.
const FILL: f32 = 0.96;
/// Part of the remaining space that is above the terrain, where the names of the peaks and the
/// sky are.
const SPACE_ABOVE: f32 = 0.8;
/// The surroundings are at least this far below the camera, as a multiple of its distance.
const BELOW_CAMERA: f32 = 0.07;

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
    /// Chooses the section such that the mesh fills a picture of the given aspect ratio
    /// (width / height), and nothing is cut off while turning.
    pub fn new(mesh: &Mesh, aspect: f32) -> Self {
        let distance = DISTANCE * mesh.radius;
        let elevation = ELEVATION.to_radians().sin_cos();
        let target = (mesh.bottom + mesh.top) / 2.0;

        // While turning, every point moves on a circle around the center. Find the
        // largest values it reaches on the way.
        let (sin, cos) = elevation;
        let (mut width, mut bottom, mut top) = (0.0f32, f32::MAX, f32::MIN);
        for [x, y, height] in &mesh.points {
            if !height.is_finite() {
                continue;
            }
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
        let half_height = half_width / aspect;
        let remaining = 2.0 * half_height * FILL - (top - bottom);
        Self {
            distance,
            target,
            elevation,
            extent: (half_width, half_height),
            shift: (top + bottom) / 2.0 + (SPACE_ABOVE - 0.5) * remaining,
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

    /// The direction from the camera to a point in the picture.
    pub fn direction(&self, x: f32, y: f32) -> [f32; 3] {
        let (half_width, half_height) = self.orbit.extent;
        let (x, y) = (x * half_width, y * half_height + self.orbit.shift);
        [0, 1, 2].map(|i| self.forward[i] + x * self.right[i] + y * self.up[i])
    }

    /// Whether a point is on the same side of the center as the camera: 1 in its direction, 0 to
    /// its left and right, and negative behind the center.
    pub fn front(&self, [x, y]: [f32; 2]) -> f32 {
        let [forward_x, forward_y, _] = self.forward;
        -(x * forward_x + y * forward_y) / (x.hypot(y) * forward_x.hypot(forward_y))
    }

    /// The altitude at which a point of the surroundings is displayed. Mountains between the
    /// camera and the terrain are lowered, so they do not hide it. `border` is the altitude of
    /// the terrain in the same direction, and `radius` where it ends.
    pub fn visible_altitude(&self, [x, y, z]: [f32; 3], border: f32, radius: f32) -> f32 {
        let distance = self.orbit.distance;
        let [camera_x, camera_y, height] = self.forward.map(|value| -distance * value);
        let (away, camera_away) = (x.hypot(y), camera_x.hypot(camera_y));
        let share = ((self.front([x, y]) - 0.2) / 0.4).clamp(0.0, 1.0);
        // from the border to slightly below the camera
        let progress = ((away - radius) / (camera_away - radius)).clamp(0.0, 1.0);
        let camera = self.orbit.target + height - BELOW_CAMERA * distance;
        let limit = border + progress * (camera - border);
        z + share * (z.min(limit) - z)
    }

    /// The direction of the north on a map, whose top is where the camera looks to.
    pub fn north(&self) -> [f32; 2] {
        [self.right[1], self.right[0]]
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::terrain::Patch;

    /// A cone with a small second summit in the north east.
    fn mesh() -> Mesh {
        let height = |x: f32, y: f32| {
            let cone = 2500.0 - 0.4 * x.hypot(y);
            let summit = 1500.0 - (x - 2000.0).hypot(y - 2000.0);
            cone.max(summit)
        };
        Mesh::new(&Patch::synthetic(5000, 101, 1, height, |_, _| [0; 3]))
    }

    #[test]
    fn picture_is_not_mirrored() {
        let orbit = Orbit::new(&mesh(), 1.5);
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
        let view = Orbit::new(&mesh(), 1.5).facing(123.0);
        assert!(view.project([0.0, 0.0, 2500.0])[1] > view.project([0.0, 0.0, 500.0])[1]);
    }

    #[test]
    fn everything_fits_exactly() {
        let mesh = mesh();
        for aspect in [0.5, 1.0, 1.6, 4.0, 10.0] {
            let orbit = Orbit::new(&mesh, aspect);
            let (mut x_max, mut y_min, mut y_max) = (0.0f32, f32::MAX, f32::MIN);
            for heading in 0..360 {
                let view = orbit.facing(heading as f32);
                for point in &mesh.points {
                    if point[2].is_finite() {
                        let [x, y, depth] = view.project(*point);
                        assert!(depth > 0.0);
                        x_max = x_max.max(x.abs());
                        y_min = y_min.min(y);
                        y_max = y_max.max(y);
                    }
                }
            }
            assert!(x_max < 0.961 && y_max < 0.961, "{aspect}: {x_max} {y_max}");
            assert!((x_max.max(y_max) - 0.96).abs() < 0.005, "{aspect}");
            let (above, below) = (0.96 - y_max, 0.96 + y_min);
            let expected = SPACE_ABOVE * (above + below);
            assert!(
                (above - expected).abs() < 0.005,
                "{aspect}: {above} {below}"
            );
        }
    }

    #[test]
    fn direction_leads_to_the_same_point() {
        let view = Orbit::new(&mesh(), 1.5).facing(200.0);
        // the camera is in the opposite direction, above the center
        let camera = [0, 1, 2].map(|i| -view.orbit.distance * view.forward[i]);
        for [x, y] in [[0.0, 0.0], [-0.8, 0.3], [0.5, -0.9]] {
            let direction = view.direction(x, y);
            let mut point = [0, 1, 2].map(|i| camera[i] + 3000.0 * direction[i]);
            point[2] += view.orbit.target;
            let [actual_x, actual_y, depth] = view.project(point);
            assert!((actual_x - x).abs() < 1e-3 && (actual_y - y).abs() < 1e-3);
            assert!((depth - 3000.0).abs() < 1.0);
        }
    }

    #[test]
    fn surroundings_are_only_lowered_in_front_of_the_terrain() {
        let mesh = mesh();
        let view = Orbit::new(&mesh, 1.5).facing(0.0);
        let altitude = |x: f32, y: f32| view.visible_altitude([x, y, 5000.0], 500.0, 5000.0);
        // the camera is in the south
        assert!((altitude(0.0, -5001.0) - 500.0).abs() < 5.0);
        assert!(altitude(0.0, -7000.0) < altitude(0.0, -8000.0));
        assert!(altitude(0.0, -8800.0) < view.orbit.target + 9000.0 * 0.174);
        assert_eq!(altitude(0.0, 6000.0), 5000.0);
        assert_eq!(altitude(6000.0, 0.0), 5000.0);
        // nothing changes where it does not hide anything
        assert_eq!(
            view.visible_altitude([0.0, -7000.0, 400.0], 500.0, 5000.0),
            400.0
        );
    }

    #[test]
    fn north_is_relative_to_the_view() {
        let orbit = Orbit::new(&mesh(), 1.5);
        for (heading, expected) in [
            (0.0, [0.0, 1.0]),
            (90.0, [-1.0, 0.0]),
            (180.0, [0.0, -1.0]),
            (270.0, [1.0, 0.0]),
        ] {
            let [x, y] = orbit.facing(heading).north();
            assert!((x - expected[0]).abs() < 1e-6 && (y - expected[1]).abs() < 1e-6);
        }
    }
}
