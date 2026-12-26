//! The sky behind the terrain.
//!
//! The sun is in the direction where it was when the aerial image was taken, so it fits to
//! the shadows on the image.
//!
//! The colors are based on photos of the sky above Swiss mountains. All kinds of light are
//! added up, and `1 - exp(-light)` turns the sum into a color. This is similar to a camera:
//! where there is a lot of light, everything gets white. The viewer (`viewer/viewer.js`)
//! contains the same calculation.

/// Light from the air, which mostly scatters blue. It decreases with the angle above the
/// horizon in degrees, as `AIR / (angle + HAZE)`: further up, there is less air to look through.
///
/// Only a small part of the sky is visible. To not only see the haze above the horizon, it gets
/// blue faster than on the photos.
const AIR: [f32; 3] = [2.0, 5.5, 11.5];
/// Makes the horizon almost white.
const HAZE: [f32; 3] = [1.5, 2.5, 3.5];
/// Light from the air around the sun.
const GLOW: [f32; 3] = [0.9, 1.5, 3.0];
/// Where the sky starts, in degrees. The surroundings end slightly below the horizon.
const HORIZON: f32 = -1.5;

/// Distances from the camera at which the haze starts, and at which it hides everything. Both
/// are multiples of the radius of the terrain. The surroundings end at the second one.
const HAZE_RANGE: [f32; 2] = [1.8, 9.8];
/// At its actual height, the sun would be far above the picture. So it is drawn this many
/// times lower.
const SUN_SCALE: f32 = 12.0;

/// The position of the sun in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sun {
    /// The compass direction: 90 is east, 180 is south.
    pub azimuth: i32,
    /// The angle above the horizon.
    pub elevation: i32,
}

#[derive(Debug, Clone, Copy)]
pub struct Sky {
    /// Direction in which the sun is drawn, with a length of 1.
    sun: [f32; 3],
}

impl Sky {
    pub fn new(sun: Sun) -> Self {
        let (sin_azimuth, cos_azimuth) = (sun.azimuth as f32).to_radians().sin_cos();
        let (sin, cos) = (sun.elevation as f32 / SUN_SCALE).to_radians().sin_cos();
        Self {
            sun: [sin_azimuth * cos, cos_azimuth * cos, sin],
        }
    }

    /// The color in a direction, from 0 to 1. Below the horizon, this is the color of haze.
    pub fn color(&self, direction: [f32; 3]) -> [f32; 3] {
        let length = |[x, y, z]: [f32; 3]| (x * x + y * y + z * z).sqrt();
        let scale = 1.0 / length(direction);
        let direction = direction.map(|value| value * scale);
        // Angles are approximated by distances on a sphere with a radius of 1.
        let height = direction[2].to_degrees() - HORIZON;
        // Smoothly reaches 0 at the horizon. It levels off below 16 further up, as the sky never
        // gets black.
        let height = (height + (height * height + 2.0).sqrt()) / 2.0;
        let height = height / (1.0 + height * height / 256.0).sqrt();
        let distance = length([0, 1, 2].map(|i| direction[i] - self.sun[i])).to_degrees();
        let glare = 4.0 / (distance * distance + 0.1);
        let glow = (-distance / 22.0).exp();
        [0, 1, 2].map(|i| 1.0 - (-AIR[i] / (height + HAZE[i]) - GLOW[i] * glow - glare).exp())
    }
}

/// How much of the surroundings is hidden by haze, from 0 to 1. The distance is a multiple of
/// the radius of the terrain.
pub fn haze(distance: f32) -> f32 {
    let [start, end] = HAZE_RANGE;
    1.0 - (1.0 - ((distance - start) / (end - start)).clamp(0.0, 1.0)).powf(1.1)
}

#[cfg(test)]
mod test {
    use super::*;

    const SUN: Sun = Sun {
        azimuth: 150,
        elevation: 60,
    };
    /// Where it is drawn.
    const SUN_HEIGHT: f32 = 60.0 / SUN_SCALE;

    /// The color as values up to 255. The angles are in degrees.
    fn color(azimuth: f32, elevation: f32) -> [f32; 3] {
        let (azimuth, elevation) = (azimuth.to_radians(), elevation.to_radians());
        let direction = [
            azimuth.sin() * elevation.cos(),
            azimuth.cos() * elevation.cos(),
            elevation.sin(),
        ];
        // the length does not matter
        let color = Sky::new(SUN).color(direction.map(|value| value * 7.0));
        color.map(|value| value * 255.0)
    }

    #[test]
    fn sky_is_blue_and_the_horizon_is_bright() {
        // the first one is where the upper edge of a picture usually is
        let [top, middle, horizon] = [8.5, 3.0, HORIZON].map(|e| color(330.0, e));
        for [red, green, blue] in [top, middle, horizon] {
            assert!(red + 20.0 < green && green + 20.0 < blue);
        }
        for i in 0..3 {
            assert!(top[i] < middle[i] && middle[i] < horizon[i]);
        }
        // similar to the upper edge of a photo from the Rigi, 80 degrees away from the sun
        for (actual, expected) in top.into_iter().zip([42.0, 92.0, 149.0]) {
            assert!((actual - expected).abs() < 10.0, "{top:?}");
        }
    }

    #[test]
    fn surroundings_disappear_in_the_haze() {
        assert_eq!(haze(0.5), 0.0);
        assert_eq!(haze(HAZE_RANGE[0]), 0.0);
        assert_eq!(haze(HAZE_RANGE[1]), 1.0);
        assert_eq!(haze(50.0), 1.0);
        assert!((0.1..0.5).contains(&haze(2.8)));
        // they end where they are not visible anymore, even on the side of the camera
        assert_eq!(haze(crate::surroundings::REACH + 1.8), 1.0);
        // and there is only haze below the horizon
        let [a, b] = [-10.0, -30.0].map(|elevation| color(330.0, elevation));
        assert!((0..3).all(|i| (a[i] - b[i]).abs() < 5.0 && a[i] > 180.0));
    }

    #[test]
    fn sun_is_in_the_right_direction() {
        assert!(color(150.0, SUN_HEIGHT).iter().all(|value| *value > 254.0));
        for (azimuth, elevation) in [
            (140.0, SUN_HEIGHT),
            (160.0, SUN_HEIGHT),
            (150.0, SUN_HEIGHT + 10.0),
            (330.0, SUN_HEIGHT),
        ] {
            assert!(color(azimuth, elevation)[0] < 200.0);
        }
        // the closer to the sun, the brighter
        let red = [330.0, 240.0, 200.0, 170.0, 155.0].map(|azimuth| color(azimuth, SUN_HEIGHT)[0]);
        assert!(red.is_sorted_by(|a, b| a < b), "{red:?}");
    }
}
