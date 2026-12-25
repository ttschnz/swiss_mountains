//! The catalogue of Swiss peaks and the regions they are in.
//!
//! The table is generated from swissNAMES3D and swissBOUNDARIES3D by
//! `examples/update_data.rs`.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::LazyLock;

use clap::ValueEnum;

const TABLE: &str = include_str!("../data/peaks.csv");

static PEAKS: LazyLock<Vec<Peak>> = LazyLock::new(|| {
    TABLE
        .lines()
        .skip(1)
        .map(|line| Peak::parse(line).unwrap_or_else(|| panic!("invalid peak: {line}")))
        .collect()
});

/// All peaks with an official name, sorted by name.
pub fn all() -> &'static [Peak] {
    &PEAKS
}

/// Names of all regions of the given type which contain at least one peak.
pub fn region_names(region_type: RegionType) -> BTreeSet<&'static str> {
    all()
        .iter()
        .flat_map(|peak| peak.regions(region_type))
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Peak {
    /// Identifier in swissNAMES3D, stays the same between releases.
    pub uuid: &'static str,
    /// LV95 east coordinate in metres.
    pub easting: i32,
    /// LV95 north coordinate in metres.
    pub northing: i32,
    /// Metres above sea level.
    pub altitude: i32,
    pub kind: PeakKind,
    /// The official name. If there are several, the first one in swissNAMES3D.
    pub name: &'static str,
    /// Official names in other languages, followed by customary names.
    pub other_names: Vec<&'static str>,
    /// Names of the regions per [RegionType], separated by '|'.
    regions: [&'static str; 4],
}

impl Peak {
    fn parse(line: &'static str) -> Option<Self> {
        let mut fields = line.split(';');
        Some(Self {
            uuid: fields.next()?,
            easting: fields.next()?.parse().ok()?,
            northing: fields.next()?.parse().ok()?,
            altitude: fields.next()?.parse().ok()?,
            kind: PeakKind::parse(fields.next()?)?,
            name: fields.next()?,
            other_names: split_list(fields.next()?).collect(),
            regions: [
                fields.next()?,
                fields.next()?,
                fields.next()?,
                fields.next()?,
            ],
        })
    }

    /// The regions this peak is in. Peaks on a border belong to both sides, peaks
    /// abroad may belong to none.
    pub fn regions(&self, region_type: RegionType) -> impl Iterator<Item = &'static str> {
        split_list(self.regions[region_type as usize])
    }

    pub fn is_in(&self, region_type: RegionType, name: &str) -> bool {
        self.regions(region_type).any(|region| region == name)
    }

    /// Whether any of the names contains `pattern`, ignoring case.
    pub fn name_contains(&self, pattern: &str) -> bool {
        let pattern = pattern.to_lowercase();
        std::iter::once(&self.name)
            .chain(&self.other_names)
            .any(|name| name.to_lowercase().contains(&pattern))
    }

    /// Horizontal distance to a point in metres.
    pub fn distance_to(&self, easting: i32, northing: i32) -> f64 {
        f64::from(self.easting - easting).hypot(f64::from(self.northing - northing))
    }
}

fn split_list(list: &'static str) -> impl Iterator<Item = &'static str> {
    list.split('|').filter(|item| !item.is_empty())
}

/// The administrative levels of swissBOUNDARIES3D. The order matches the columns
/// in the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[clap(rename_all = "kebab_case")]
pub enum RegionType {
    /// Country
    Landesgebiet,
    /// Canton
    Kantonsgebiet,
    /// District
    Bezirksgebiet,
    /// Municipality
    Hoheitsgebiet,
}

impl fmt::Display for RegionType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RegionType::Landesgebiet => "landesgebiet",
            RegionType::Kantonsgebiet => "kantonsgebiet",
            RegionType::Bezirksgebiet => "bezirksgebiet",
            RegionType::Hoheitsgebiet => "hoheitsgebiet",
        })
    }
}

/// The object types of swissNAMES3D which are considered a peak.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
#[clap(rename_all = "kebab_case")]
pub enum PeakKind {
    AlpinerGipfel,
    Hauptgipfel,
    Gipfel,
}

impl PeakKind {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "Alpiner Gipfel" => Some(Self::AlpinerGipfel),
            "Hauptgipfel" => Some(Self::Hauptgipfel),
            "Gipfel" => Some(Self::Gipfel),
            _ => None,
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    fn find(name: &str, altitude: i32) -> &'static Peak {
        all()
            .iter()
            .find(|peak| peak.name == name && peak.altitude == altitude)
            .unwrap_or_else(|| panic!("{name} should exist"))
    }

    #[test]
    fn table_is_complete() {
        assert!(all().len() > 5000);
        let mut uuids: Vec<_> = all().iter().map(|peak| peak.uuid).collect();
        uuids.sort_unstable();
        uuids.dedup();
        assert_eq!(
            uuids.len(),
            all().len(),
            "every peak should exist only once"
        );
        for peak in all() {
            assert!(!peak.name.is_empty());
            assert!((2_480_000..2_840_000).contains(&peak.easting), "{peak:?}");
            assert!((1_070_000..1_300_000).contains(&peak.northing), "{peak:?}");
            assert!((200..4700).contains(&peak.altitude), "{peak:?}");
        }
    }

    #[test]
    fn regions_of_niesen() {
        let niesen = find("Niesen", 2362);
        let regions = |region_type| niesen.regions(region_type).collect::<Vec<_>>();
        assert_eq!(regions(RegionType::Landesgebiet), ["Schweiz"]);
        assert_eq!(regions(RegionType::Kantonsgebiet), ["Bern"]);
        assert_eq!(
            regions(RegionType::Bezirksgebiet),
            ["Frutigen-Niedersimmental"]
        );
        assert!(regions(RegionType::Hoheitsgebiet).contains(&"Reichenbach im Kandertal"));
        assert!(niesen.is_in(RegionType::Kantonsgebiet, "Bern"));
        assert!(!niesen.is_in(RegionType::Kantonsgebiet, "Ber"));
    }

    #[test]
    fn border_peaks_belong_to_both_sides() {
        // The highest peak of the canton of Bern. Its coordinates are 3.2 metres
        // on the Valais side of the border line.
        let finsteraarhorn = find("Finsteraarhorn", 4274);
        assert_eq!(
            finsteraarhorn
                .regions(RegionType::Kantonsgebiet)
                .collect::<Vec<_>>(),
            ["Bern", "Valais"]
        );
    }

    #[test]
    fn names_of_the_same_peak_are_merged() {
        let kesch = all()
            .iter()
            .filter(|peak| peak.name_contains("piz kesch"))
            .collect::<Vec<_>>();
        assert_eq!(kesch.len(), 1);
        assert!(kesch[0].name_contains("Piz d'Es-cha"));
        // customary names are never the main one
        let julier = all()
            .iter()
            .find(|p| p.name_contains("Piz Julier"))
            .unwrap();
        assert_eq!(julier.name, "Piz Güglia");
    }

    #[test]
    fn region_names_are_listed() {
        let cantons = region_names(RegionType::Kantonsgebiet);
        assert!(cantons.contains("Graubünden"));
        assert!(cantons.len() <= 26);
    }

    #[test]
    fn distance() {
        let niesen = find("Niesen", 2362);
        let distance = niesen.distance_to(niesen.easting + 300, niesen.northing - 400);
        assert_eq!(distance, 500.0);
    }
}
