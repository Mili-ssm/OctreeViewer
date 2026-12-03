//! Test-only constructors and fixtures: small leaves, so small fixtures still build multi-level trees. V8
//! fixes the leaf limit at 64 000 points; production paths cannot lower it.

use std::path::Path;

use las::{Builder, Point, Vlr, Writer, point::Format};

use crate::{ConvertError, ConvertOptions};

pub(crate) fn leaf_new(
    points_per_block: u64,
    max_quantization_error: f64,
) -> Result<ConvertOptions, ConvertError> {
    Ok(ConvertOptions::new(max_quantization_error)?
        .with_leaf_point_limit_for_tests(points_per_block))
}

pub(crate) fn leaf_budget(
    points_per_block: u64,
    max_quantization_error: f64,
    max_memory_bytes: u64,
) -> Result<ConvertOptions, ConvertError> {
    Ok(
        ConvertOptions::with_memory_budget(max_quantization_error, max_memory_bytes)?
            .with_leaf_point_limit_for_tests(points_per_block),
    )
}

/// Writes a LAS 1.2 format-0 file with the given points, a 0.001 scale, the per-axis floor of the
/// minimum as offset, and `vlrs`.
pub(crate) fn write_las(path: &Path, points: &[[f64; 3]], vlrs: Vec<Vlr>) {
    let mut builder = Builder::from((1, 2));
    builder.point_format = Format::new(0).unwrap();
    let offset = |axis: usize| {
        points
            .iter()
            .map(|p| p[axis])
            .fold(f64::MAX, f64::min)
            .floor()
    };
    let transform = |axis| las::Transform {
        scale: 0.001,
        offset: offset(axis),
    };
    builder.transforms = las::Vector {
        x: transform(0),
        y: transform(1),
        z: transform(2),
    };
    builder.vlrs = vlrs;
    let mut writer = Writer::from_path(path, builder.into_header().unwrap()).unwrap();
    for p in points {
        writer
            .write_point(Point {
                x: p[0],
                y: p[1],
                z: p[2],
                ..Point::default()
            })
            .unwrap();
    }
}
