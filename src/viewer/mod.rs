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

use crate::peaks::Peak;
use crate::sky::Sun;
use crate::surroundings::{self, Surroundings};
use crate::terrain::Patch;

/// The program that displays the terrain.
pub const SCRIPT: &str = include_str!("viewer.js");

/// Increase this whenever the output of [scene] changes in a way that older viewers do
/// not understand. New fields are not a problem, as unknown ones get ignored.
const FORMAT_VERSION: u32 = 1;

/// Heights are rounded to a multiple of this, in metres.
const HEIGHT_STEP: f32 = 1.0;

/// Quality of the image of the surroundings from 0 to 100. The image is small and gets magnified,
/// so wrong colors would be visible as large spots.
const SURROUNDINGS_QUALITY: f32 = 80.0;

/// Returns a script with everything that is necessary to display the terrain.
///
/// `center` contains the LV95 coordinates of the origin, and everything else is relative
/// to it. The terrain is a list of square patches with their own resolution, so that it
/// is possible to add other areas. `sun` is its compass direction and the angle above the
/// horizon in degrees. The [surroundings] are optional, as older decks do not have them.
///
/// The first one of the `peaks` is the mountain that has to be guessed. The names of the
/// others are only revealed together with it, as far as there is enough space. So they have
/// to be ordered by importance.
pub fn scene(
    patch: &Patch,
    surroundings: &Surroundings,
    sun: Sun,
    peaks: &[&Peak],
    texture_quality: f32,
) -> Result<String> {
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
    let area = patch.area;
    let peaks = peaks.iter().map(|peak| {
        let (x, y) = (peak.easting - area.easting, peak.northing - area.northing);
        json!({ "name": peak.name, "position": [x, y, peak.altitude] })
    });
    let [width, height] = surroundings::IMAGE_SIZE;
    let image = crate::webp::encode(&surroundings.image, width, height, SURROUNDINGS_QUALITY)?;
    let scene = json!({
        "version": FORMAT_VERSION,
        "center": [area.easting, area.northing],
        "peaks": peaks.collect::<Vec<_>>(),
        "sun": [sun.azimuth, sun.elevation],
        "patches": [{
            "radius": patch.area.radius,
            "grid": patch.grid,
            "base": base - HEIGHT_STEP,
            "step": HEIGHT_STEP,
            "heights": BASE64_STANDARD.encode(heights::encode(&quantized, patch.grid)),
            "texture": data_url(&texture),
        }],
        "surroundings": {
            "radius": surroundings.radius,
            "rings": surroundings::RINGS,
            "sectors": surroundings::SECTORS,
            "base": surroundings.base,
            "step": surroundings.step,
            "fade": surroundings.fade,
            "heights": BASE64_STANDARD.encode(&surroundings.heights),
            "image": data_url(&image),
            "overlap": surroundings::OVERLAP,
        },
    });
    Ok(to_script(&scene.to_string()))
}

/// Assigns json to a variable. Umlauts are escaped, as it is not certain that a script is
/// read as UTF-8 everywhere.
fn to_script(json: &str) -> String {
    let mut script = String::with_capacity(json.len() + 50);
    script.push_str("window.swissMountainsScene=");
    for character in json.chars() {
        if character.is_ascii() {
            script.push(character);
        } else {
            for unit in character.encode_utf16(&mut [0; 2]) {
                script.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    script.push_str(";\n");
    script
}

fn data_url(image: &[u8]) -> String {
    format!("data:image/webp;base64,{}", BASE64_STANDARD.encode(image))
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::camera::Orbit;
    use crate::mesh::Mesh;
    use crate::peaks;
    use crate::render::{render, Scene};
    use crate::sky::Sky;
    use serde_json::Value;
    use std::io::Write;
    use std::process::{Command, Stdio};

    const SUN: Sun = Sun {
        azimuth: 240,
        elevation: 45,
    };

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

    /// Most tests do not need any peaks.
    fn scene(patch: &Patch, texture_quality: f32) -> Result<String> {
        scene_with_peaks(patch, &[], texture_quality)
    }

    fn scene_with_peaks(patch: &Patch, peaks: &[&Peak], texture_quality: f32) -> Result<String> {
        let surroundings = Surroundings::new(patch, &Mesh::new(patch));
        super::scene(patch, &surroundings, SUN, peaks, texture_quality)
    }

    /// The Niesen and all peaks within 4 km.
    fn peaks() -> Vec<&'static Peak> {
        let mut peaks = peaks::all().iter();
        let niesen = peaks.find(|peak| peak.name == "Niesen").unwrap();
        let mut peaks = vec![niesen];
        peaks.extend(niesen.neighbours(4000.0));
        peaks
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
    fn viewer_creates_the_same_surroundings() {
        let patch = patch(50);
        let surroundings = Surroundings::new(&patch, &Mesh::new(&patch));
        let script = "
            const mesh = viewer.createSurroundings(scene.surroundings);
            return [...mesh.triangles].map((index) => [
                ...mesh.points.subarray(4 * index, 4 * index + 3),
                ...mesh.coordinates.subarray(2 * index, 2 * index + 2),
            ]);";
        let Some(corners) = run(&scene(&patch, 50.0).unwrap(), script) else {
            return;
        };
        let corners: Vec<Vec<f32>> = corners.as_array().unwrap().iter().map(numbers).collect();
        // Mountains in front of the terrain are lowered while drawing. There are none here.
        let view = Orbit::new(&Mesh::new(&patch), 1.6).facing(0.0);
        let expected: Vec<_> = surroundings.triangles(&view).flatten().collect();
        assert_eq!(corners.len(), expected.len());
        for (actual, (point, position)) in corners.iter().zip(expected) {
            for (actual, expected) in actual.iter().zip(point.into_iter().chain(position)) {
                assert!((actual - expected).abs() < 0.02, "{actual} != {expected}");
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
            return viewer.project(camera, { right, up, forward }, [500, -1500, 1800]);";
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
    fn viewer_knows_what_is_hidden() {
        // a ridge from north to south, and nothing in the far west
        let height = |x: f32, _| match x {
            1300.0..1700.0 => 1500.0,
            -3000.0.. => 500.0,
            _ => f32::NAN,
        };
        let patch = Patch::synthetic(4000, 100, 1, height, |_, _| [0; 3]);
        let script = "
            const [{ grid, radius }] = scene.patches;
            const { points } = viewer.createMesh(scene.patches[0]);
            const camera = { distance: 7200, target: 1000, highest: 1500 };
            const isHidden = (heading, position) => {
                const axes = viewer.cameraAxes(heading, 10);
                return viewer.isHidden({ points, grid, radius }, camera, axes, position);
            };
            const headings = [0, 90, 180, 270];
            return [
                headings.map((heading) => isHidden(heading, [0, 0, 600])),
                headings.map((heading) => isHidden(heading, [0, 0, 1450])),
                headings.map((heading) => isHidden(heading, [-3500, 0, 600])),
            ];";
        let Some(actual) = run(&scene(&patch, 50.0).unwrap(), script) else {
            return;
        };
        // the ridge is only in the way when looking from east to west
        assert_eq!(actual[0], json!([false, false, false, true]));
        assert_eq!(
            actual[1],
            json!([false, false, false, false]),
            "it is almost as high"
        );
        assert_eq!(
            actual[2],
            json!([true, true, true, true]),
            "there is no terrain"
        );
    }

    #[test]
    fn viewer_finds_space_for_labels() {
        let script = "
            // 60 x 20 pixels, above a summit which is 40 pixels lower
            const place = (x, ...obstacles) =>
                viewer.placeLabel([x, 100], 40, [60, 20], obstacles, 400);
            return [
                [place(200), place(10), place(395)],
                [place(200, [215, 30, 300, 50]), place(200, [100, 30, 180, 50])],
                [place(200, [190, 30, 300, 50]), place(200, [190, 70, 300, 90])],
                [place(200, [215, 70, 300, 90]), place(200, [190, 110, 300, 130])],
                [place(200, [100, 30, 170, 50], [225, 30, 300, 50])],
                [place(200, [180, 0, 180, 90, 8]), place(200, [190, 0, 190, 90, 8])],
            ];";
        let Some(actual) = run(&scene(&patch(10), 50.0).unwrap(), script) else {
            return;
        };
        assert_eq!(actual[0], json!([170, 0, 340]), "within the picture");
        assert_eq!(actual[1], json!([150, 185]), "next to another label");
        assert_eq!(actual[2], json!([null, null]), "the line would be covered");
        assert_eq!(actual[3], json!([170, 170]), "not in the way");
        assert_eq!(actual[4], json!([null]), "too little space");
        assert_eq!(actual[5], json!([193, 200]), "extra distance, if possible");
    }

    #[test]
    fn viewer_drops_what_is_short() {
        let script = "
            const drop = (list, minimum) => viewer.dropShort(list.map(Boolean), minimum).map(Number);
            return [
                drop([1, 1, 0, 1, 0, 0, 1], 3), // the end is connected to the start
                drop([0, 1, 1, 0, 1, 1, 1], 3),
                drop([1, 1, 1], 3),
            ];";
        let Some(actual) = run(&scene(&patch(10), 50.0).unwrap(), script) else {
            return;
        };
        let expected = json!([[1, 1, 0, 0, 0, 0, 1], [0, 0, 0, 0, 1, 1, 1], [1, 1, 1]]);
        assert_eq!(actual, expected);
    }

    fn parse(scene: &str) -> Value {
        let json = scene
            .strip_prefix("window.swissMountainsScene=")
            .and_then(|scene| scene.strip_suffix(";\n"))
            .unwrap();
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn scene_contains_the_location() {
        let scene = parse(&scene(&patch(10), 50.0).unwrap());
        assert_eq!(scene["center"], json!([2_600_000, 1_200_000]));
        assert_eq!(scene["sun"], json!([240, 45]));
        assert_eq!(scene["patches"][0]["radius"], 4000);
        let texture = scene["patches"][0]["texture"].as_str().unwrap();
        assert!(texture.starts_with("data:image/webp;base64,UklGR")); // RIFF
    }

    #[test]
    fn scene_contains_the_peaks() {
        let peaks = peaks();
        let mut patch = patch(10);
        patch.area.easting = peaks[0].easting;
        patch.area.northing = peaks[0].northing - 100;
        let script = scene_with_peaks(&patch, &peaks, 50.0).unwrap();
        assert!(script.is_ascii());
        let labels = &parse(&script)["peaks"];
        let expected = json!({ "name": "Niesen", "position": [0, 100, 2362] });
        assert_eq!(labels[0], expected);
        let names = labels
            .as_array()
            .unwrap()
            .iter()
            .map(|label| &label["name"]);
        assert!(names.eq(peaks.iter().map(|peak| peak.name)));
        assert!(peaks.iter().any(|peak| peak.name == "Meiehöri"));
    }

    #[test]
    #[ignore = "creates files for tests/viewer.test.mjs"]
    fn write_scene_for_browser_test() {
        let peaks = peaks();
        let mut patch = patch(40);
        patch.area.easting = peaks[0].easting;
        patch.area.northing = peaks[0].northing;
        for height in &mut patch.heights {
            *height -= 1000.0; // low enough to not hide any of the peaks
        }
        // a red mark on the ground that has a name as well, to compare where they are
        let (row, column) = (15, 30);
        let (x, y) = patch.position(row, column);
        for index in 0..patch.texture_size.pow(2) {
            let distance = |index, center| {
                (index as f32 + 0.5) / patch.texture_size as f32 - (center as f32 + 0.5) / 40.0
            };
            let to_east = distance(index % patch.texture_size, column);
            let to_south = distance(index / patch.texture_size, row);
            if to_east.hypot(to_south) < 0.03 {
                patch.texture[3 * index..][..3].copy_from_slice(&[255, 0, 0]);
            }
        }
        let mut scene = parse(&scene_with_peaks(&patch, &peaks, 90.0).unwrap());
        let mark = json!({ "name": "Mark", "position": [x, y, patch.heights[row * 40 + column]] });
        scene["peaks"].as_array_mut().unwrap().push(mark);
        let path = |name| format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::write(path("scene.js"), to_script(&scene.to_string())).unwrap();
        // how it should look in the viewer, which gets compressed images
        let compress = |image: &[u8], width: usize, height: usize, quality: f32| {
            let file = crate::webp::encode(image, width, height, quality).unwrap();
            webp::Decoder::new(&file).decode().unwrap().to_vec()
        };
        let mesh = Mesh::new(&patch);
        let mut surroundings = Surroundings::new(&patch, &mesh);
        let [width, height] = surroundings::IMAGE_SIZE;
        surroundings.image = compress(&surroundings.image, width, height, SURROUNDINGS_QUALITY);
        patch.texture = compress(&patch.texture, 64, 64, 90.0);
        let scene = Scene {
            patch: &patch,
            mesh: &mesh,
            surroundings: &surroundings,
            sky: &Sky::new(SUN),
        };
        let picture = render(&scene, &Orbit::new(&mesh, 1.6).facing(270.0), 400, 250);
        let picture = webp::Encoder::from_rgb(&picture, 400, 250).encode_lossless();
        std::fs::write(path("scene.webp"), &*picture).unwrap();
    }

    #[test]
    fn script_does_not_interfere_with_anki_templates() {
        // these would be interpreted as fields if the script is ever put in a template
        assert!(!SCRIPT.contains("{{") && !SCRIPT.contains("}}"));
    }
}
