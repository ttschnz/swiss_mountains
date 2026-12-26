//! Interactive 3D view of the terrain for browsers, including the ones in Anki.
//!
//! Instead of a video, a card contains the terrain itself: the heights and the aerial
//! image, which together are much smaller. [SCRIPT] draws it on the device using WebGL.
//!
//! The data of a mountain is a script as well, which only assigns it to a variable. This
//! is the only way to load a file that works everywhere: depending on the platform, cards
//! are not allowed to read other files, not even those next to them.

mod heights;

use anyhow::{anyhow, Result};
use base64::prelude::{Engine, BASE64_STANDARD};
use serde_json::json;

use crate::terrain::Patch;

/// The program that displays the terrain.
pub const SCRIPT: &str = include_str!("viewer.js");

/// Increase this whenever the output of [scene] changes in a way that older viewers do
/// not understand. New fields are not a problem, as unknown ones get ignored.
const FORMAT_VERSION: u32 = 1;

/// Heights are rounded to a multiple of this, in metres.
const HEIGHT_STEP: f32 = 1.0;

/// Returns a script with everything that is necessary to display the terrain.
///
/// `center` contains the LV95 coordinates of the origin, and everything else is relative
/// to it. The terrain is a list of square patches with their own resolution, so that it
/// is possible to add a coarser version of the wider surroundings.
pub fn scene(patch: &Patch, texture_quality: f32) -> Result<String> {
    let base = patch
        .heights
        .iter()
        .copied()
        .filter(|height| height.is_finite())
        .reduce(f32::min)
        .ok_or_else(|| anyhow!("there is no terrain"))?;
    // 0 is reserved for missing data
    let quantized: Vec<u16> = patch
        .heights
        .iter()
        .map(|height| match height.is_finite() {
            true => ((height - base) / HEIGHT_STEP).round() as u16 + 1,
            false => 0,
        })
        .collect();
    let texture = crate::webp::encode(
        &patch.texture,
        patch.texture_size,
        patch.texture_size,
        texture_quality,
    )?;
    let scene = json!({
        "version": FORMAT_VERSION,
        "center": [patch.area.easting, patch.area.northing],
        "patches": [{
            "radius": patch.area.radius,
            "grid": patch.grid,
            "base": base - HEIGHT_STEP,
            "step": HEIGHT_STEP,
            "heights": BASE64_STANDARD.encode(heights::encode(&quantized, patch.grid)),
            "texture": format!("data:image/webp;base64,{}", BASE64_STANDARD.encode(texture)),
        }],
    });
    Ok(format!("window.swissMountainsScene={scene};\n"))
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::camera::Orbit;
    use crate::mesh::Mesh;
    use serde_json::Value;
    use std::io::Write;
    use std::process::{Command, Stdio};

    fn patch(grid: usize) -> Patch {
        let height = |x: f32, y: f32| {
            if (x - 1000.0).hypot(y + 2000.0) < 800.0 {
                f32::NAN
            } else {
                2500.0 - 0.3 * x.hypot(y) + 200.0 * (x / 700.0).sin()
            }
        };
        Patch::synthetic(4000, grid, 64, height, |x, _| [100, 150, (x / 50.0) as u8])
    }

    /// Terrain with many small holes, and therefore a lot of walls.
    fn scattered_patch(grid: usize) -> Patch {
        let height = |x: f32, y: f32| {
            let noise = ((x * 12.9898 + y * 78.233).sin() * 43758.547).rem_euclid(1.0);
            if noise < 0.2 {
                f32::NAN
            } else {
                1000.0 + 500.0 * noise
            }
        };
        Patch::synthetic(4000, grid, 1, height, |_, _| [0; 3])
    }

    /// Executes javascript, where `viewer` contains the exported functions of the viewer
    /// and `scene` the one that is given. The script has to return a value. Tests are
    /// skipped if node.js is not installed.
    fn run(scene: &str, script: &str) -> Option<Value> {
        let node = Command::new("node")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn();
        let Ok(mut node) = node else {
            eprintln!("node.js is not installed, skipping this test");
            return None;
        };
        let viewer = format!("{}/src/viewer/viewer.js", env!("CARGO_MANIFEST_DIR"));
        let program = format!(
            "const window = {{}};\n{scene}\n\
            const scene = window.swissMountainsScene;\n\
            const viewer = require({viewer:?});\n\
            console.log(JSON.stringify((() => {{ {script} }})()));"
        );
        let mut stdin = node.stdin.take().unwrap();
        stdin.write_all(program.as_bytes()).unwrap();
        drop(stdin);
        let output = node.wait_with_output().unwrap();
        assert!(output.status.success());
        Some(serde_json::from_slice(&output.stdout).unwrap())
    }

    fn numbers(value: &Value) -> Vec<f32> {
        let values = value.as_array().unwrap().iter();
        // there is no NaN in json
        values
            .map(|value| value.as_f64().map_or(f32::NAN, |value| value as f32))
            .collect()
    }

    #[test]
    fn viewer_creates_the_same_mesh() {
        let patches = [2, 3, 10, 50, 101].map(patch);
        for patch in patches.into_iter().chain([scattered_patch(80)]) {
            let expected = Mesh::new(&patch);
            let scene = scene(&patch, 50.0).unwrap();
            let script = "
                const { points, terrain, wall, bottom, top } = viewer.createMesh(scene.patches[0]);
                return [[...points], [...terrain], [...wall], [bottom, top]];";
            let Some(mesh) = run(&scene, script) else {
                return;
            };
            let [points, terrain, wall, range] = [0, 1, 2, 3].map(|i| numbers(&mesh[i]));

            let triangles = |values: &[f32]| values.iter().map(|v| *v as u32).collect::<Vec<_>>();
            assert_eq!(triangles(&terrain), expected.terrain.as_flattened());
            assert_eq!(triangles(&wall), expected.wall.as_flattened());
            // altitudes are rounded to a metre
            assert!((range[0] - expected.bottom).abs() < 0.01);
            assert!((range[1] - expected.top).abs() <= 0.501);
            let points = points.as_chunks::<3>().0;
            assert_eq!(points.len(), expected.points.len());
            for (point, expected) in points.iter().zip(&expected.points) {
                assert!((point[0] - expected[0]).abs() < 0.01);
                assert!((point[1] - expected[1]).abs() < 0.01);
                assert_eq!(point[2].is_nan(), expected[2].is_nan());
                assert!(point[2].is_nan() || (point[2] - expected[2]).abs() <= 0.501);
            }
        }
    }

    #[test]
    fn viewer_uses_the_same_camera() {
        let patch = patch(60);
        let script = "
            const outline = viewer.findOutline(viewer.createMesh(scene.patches[0]), 4000);
            const camera = viewer.fitCamera(outline, 4000, 1.6);
            const { right, up, forward } = viewer.cameraAxes(70, camera.elevation);
            // the same calculation as in the shader
            const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            const p = [500, -1500, 1800 - camera.target];
            const depth = dot(p, forward) + camera.distance;
            return [
                dot(p, right) / camera.extent[0] / depth,
                (dot(p, up) - camera.shift * depth) / camera.extent[1] / depth,
                depth,
            ];";
        let Some(actual) = run(&scene(&patch, 50.0).unwrap(), script) else {
            return;
        };
        let expected = Orbit::new(&Mesh::new(&patch), 1.6)
            .facing(70.0)
            .project([500.0, -1500.0, 1800.0]);
        for (actual, expected) in numbers(&actual).iter().zip(expected) {
            assert!(
                (actual / expected - 1.0).abs() < 1e-3,
                "{actual} != {expected}"
            );
        }
    }

    #[test]
    fn everything_stays_visible_when_tilting() {
        let script = "
            const mesh = viewer.createMesh(scene.patches[0]);
            const outline = viewer.findOutline(mesh, 4000);
            const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            // the largest distance from the center of the picture
            return [0, 10, 25, 45].map((elevation) => {
                const camera = viewer.fitCamera(outline, 4000, 1.6, elevation);
                let largest = 0;
                for (let heading = 0; heading < 360; heading += 5) {
                    const { right, up, forward } = viewer.cameraAxes(heading, elevation);
                    for (let i = 0; i < mesh.points.length; i += 3) {
                        const [x, y, z] = mesh.points.subarray(i, i + 3);
                        if (Number.isNaN(z)) continue;
                        // the same calculation as in the shader
                        const p = [x, y, z - camera.target];
                        const depth = dot(p, forward) + camera.distance;
                        largest = Math.max(
                            largest,
                            Math.abs(dot(p, right) / depth / camera.extent[0]),
                            Math.abs((dot(p, up) / depth - camera.shift) / camera.extent[1]),
                        );
                    }
                }
                return largest;
            });";
        let Some(largest) = run(&scene(&patch(60), 50.0).unwrap(), script) else {
            return;
        };
        // it fills the picture, and nothing is cut off
        for largest in numbers(&largest) {
            assert!((0.955..0.961).contains(&largest), "{largest}");
        }
    }

    #[test]
    fn scene_contains_the_location() {
        let scene = scene(&patch(10), 50.0).unwrap();
        let json = scene
            .strip_prefix("window.swissMountainsScene=")
            .and_then(|scene| scene.strip_suffix(";\n"))
            .unwrap();
        let scene: Value = serde_json::from_str(json).unwrap();
        assert_eq!(scene["center"], json!([2_600_000, 1_200_000]));
        assert_eq!(scene["patches"][0]["radius"], 4000);
        let texture = scene["patches"][0]["texture"].as_str().unwrap();
        assert!(texture.starts_with("data:image/webp;base64,UklGR")); // RIFF
    }

    #[test]
    #[ignore = "creates a file for tests/viewer.test.mjs"]
    fn write_scene_for_browser_test() {
        let path = format!("{}/tests/data/scene.js", env!("CARGO_MANIFEST_DIR"));
        std::fs::write(path, scene(&patch(40), 50.0).unwrap()).unwrap();
    }

    #[test]
    fn script_does_not_interfere_with_anki_templates() {
        // these would be interpreted as fields if the script is ever put in a template
        assert!(!SCRIPT.contains("{{") && !SCRIPT.contains("}}"));
    }
}
