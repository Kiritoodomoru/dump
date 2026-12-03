use serde::{Deserialize, Serialize};

const EARTH_RADIUS_M: f64 = 6_371_000.0;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RadarPoint {
    /// Normalized X in [-1.0, 1.0], where +X is East.
    pub x: f64,
    /// Normalized Y in [-1.0, 1.0], where +Y is North.
    pub y: f64,
    pub distance_m: f64,
    pub bearing_deg: f64,
    pub clamped: bool,
}

/// Great-circle distance in meters using the Haversine formula.
pub fn haversine_distance_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let d_lat = (lat2 - lat1).to_radians();
    let d_lon = (lon2 - lon1).to_radians();
    let r_lat1 = lat1.to_radians();
    let r_lat2 = lat2.to_radians();

    let a = (d_lat / 2.0).sin().powi(2)
        + r_lat1.cos() * r_lat2.cos() * (d_lon / 2.0).sin().powi(2);
    let c = 2.0 * a.sqrt().atan2((1.0 - a).sqrt());
    EARTH_RADIUS_M * c
}

/// Initial compass bearing in degrees [0, 360), where 0 = North, 90 = East.
pub fn initial_bearing_deg(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let r_lat1 = lat1.to_radians();
    let r_lat2 = lat2.to_radians();
    let d_lon = (lon2 - lon1).to_radians();

    let y = d_lon.sin() * r_lat2.cos();
    let x = r_lat1.cos() * r_lat2.sin() - r_lat1.sin() * r_lat2.cos() * d_lon.cos();
    (y.atan2(x).to_degrees() + 360.0) % 360.0
}

pub fn compass_cardinal(bearing_deg: f64) -> (&'static str, &'static str) {
    let idx = (((bearing_deg + 22.5) % 360.0) / 45.0).floor() as usize;
    match idx {
        0 => ("N", "↑"),
        1 => ("NE", "↗"),
        2 => ("E", "→"),
        3 => ("SE", "↘"),
        4 => ("S", "↓"),
        5 => ("SW", "↙"),
        6 => ("W", "←"),
        _ => ("NW", "↖"),
    }
}

pub fn format_distance(meters: f64) -> String {
    if meters < 1000.0 {
        format!("{}m", meters.round() as i64)
    } else if meters < 10_000.0 {
        format!("{:.2}km", meters / 1000.0)
    } else {
        format!("{:.1}km", meters / 1000.0)
    }
}

/// Projects a target lat/lon relative to the viewer's origin onto a unit radar circle of `range_m`.
pub fn project_radar_point(
    origin_lat: f64,
    origin_lon: f64,
    target_lat: f64,
    target_lon: f64,
    range_m: f64,
) -> RadarPoint {
    let distance_m = haversine_distance_m(origin_lat, origin_lon, target_lat, target_lon);
    let bearing_deg = initial_bearing_deg(origin_lat, origin_lon, target_lat, target_lon);
    let safe_range = range_m.max(1.0);
    let ratio = distance_m / safe_range;
    let clamped = ratio > 1.0;
    let r = ratio.min(1.0);
    let rad = bearing_deg.to_radians();

    RadarPoint {
        x: r * rad.sin(),
        y: r * rad.cos(),
        distance_m,
        bearing_deg,
        clamped,
    }
}

/// Deterministic ~1km grid snap for `fuzzy` location privacy mode so coordinates
/// cannot be averaged back to the user's exact street address.
pub fn fuzz_coordinates(lat: f64, lon: f64) -> (f64, f64) {
    // 0.01 deg latitude ≈ 1.11 km
    let step_lat = 0.01;
    let cos_lat = lat.to_radians().cos().abs().max(0.2);
    let step_lon = 0.01 / cos_lat;

    let snapped_lat = (lat / step_lat).round() * step_lat;
    let snapped_lon = (lon / step_lon).round() * step_lon;
    (snapped_lat, snapped_lon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_and_bearing_sanity() {
        // ~1.11km straight north
        let d = haversine_distance_m(37.7700, -122.4200, 37.7800, -122.4200);
        assert!((d - 1111.95).abs() < 15.0);

        let b = initial_bearing_deg(37.7700, -122.4200, 37.7800, -122.4200);
        assert!(b < 1.0 || b > 359.0);
        assert_eq!(compass_cardinal(b), ("N", "↑"));
    }

    #[test]
    fn radar_projection_clamps_outside_range() {
        let p = project_radar_point(37.7700, -122.4200, 37.8000, -122.4200, 1000.0);
        assert!(p.clamped);
        assert!((p.y - 1.0).abs() < 0.01);
        assert!(p.x.abs() < 0.01);
    }

    #[test]
    fn fuzzy_coordinates_stay_within_grid() {
        let (fl, fo) = fuzz_coordinates(37.7749, -122.4194);
        let d = haversine_distance_m(37.7749, -122.4194, fl, fo);
        assert!(d < 1200.0);
    }
}
