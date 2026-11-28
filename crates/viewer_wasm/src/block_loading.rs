use viewer_core::{BlockId, PointBatch, PointBlock};
use viewer_format::OctreeReader;
use viewer_render_wgpu::ColorMode;

/// Schema index of the `intensity` column, the one a block without the selected column is
/// painted with (v8 pre-revision LOD rows keep only what the viewer draws).
pub(crate) fn intensity_index(schema: &[viewer_core::AttributeDescriptor]) -> Option<u32> {
    schema
        .iter()
        .position(|descriptor| descriptor.name() == "intensity")
        .and_then(|index| u32::try_from(index).ok())
}

/// Paints `geometry` with the selected `(column, component)` and its range. A block that omits
/// that column (a LOD block of `v8.1-pre`) is painted with intensity and intensity's global
/// range instead; when it has no intensity either, the block keeps the display colours it has.
fn paint_selected_attribute<E: std::fmt::Display>(
    reader: &mut dyn OctreeReader<Error = E>,
    id: BlockId,
    geometry: PointBatch,
    (index, component): (u32, u32),
    range: Option<[f64; 2]>,
) -> Result<PointBatch, String> {
    // The same rule as the async path (`substitute_column`), so both paint a block alike.
    let schema = reader.metadata().hierarchy().attributes().to_vec();
    let Some(painted) = crate::lod_driver::substitute_column(index, &schema, |column| {
        reader.attribute_present(id, column)
    })
    .map_err(|e| e.to_string())?
    else {
        return Ok(geometry);
    };
    let (index, component, range) = if painted == index {
        (index, component, range)
    } else {
        let range = reader
            .attribute_range(painted, 0)
            .map_err(|e| e.to_string())?;
        (painted, 0, range)
    };
    let column = reader
        .read_attribute(id, index)
        .map_err(|e| e.to_string())?;
    viewer_render_wgpu::colorize_attribute(geometry, &column, component, range)
        .map_err(str::to_owned)
}

/// Loads only the payloads required by the current presentation mode.
pub(crate) fn load_render_block<E: std::fmt::Display>(
    reader: &mut dyn OctreeReader<Error = E>,
    id: BlockId,
    mode: Option<ColorMode>,
    selected_attribute: Option<(u32, u32)>,
    selected_range: Option<[f64; 2]>,
) -> Result<PointBlock, String> {
    let mut geometry = if selected_attribute.is_none() && mode == Some(ColorMode::Rgb) {
        reader.read_geometry(id)
    } else {
        reader.read_positions(id)
    }
    .map_err(|error| error.to_string())?;
    if let Some(selected) = selected_attribute {
        geometry = paint_selected_attribute(reader, id, geometry, selected, selected_range)?;
    }
    let requested_attribute = match mode {
        Some(ColorMode::Intensity) => Some("intensity"),
        Some(ColorMode::Classification) => Some("classification"),
        _ => None,
    };
    let mut attributes = Vec::new();
    if reader.has_attributes()
        && let Some(name) = requested_attribute
        && let Some(index) = reader
            .metadata()
            .hierarchy()
            .attributes()
            .iter()
            .position(|descriptor| descriptor.name() == name)
    {
        let index = u32::try_from(index).map_err(|_| "attribute schema is too large".to_owned())?;
        if reader
            .attribute_present(id, index)
            .map_err(|e| e.to_string())?
        {
            attributes.push(
                reader
                    .read_attribute(id, index)
                    .map_err(|e| e.to_string())?,
            );
        }
    }
    Ok(PointBlock::new(id, geometry, attributes))
}

/// Loads a block for the cells path: positions and RGB plus the intensity and classification
/// columns in every colour mode (R3-Q32), so the cells carry them and a mode change never
/// rebuilds them. The CPU path keeps loading only what its mode needs ([`load_render_block`]).
pub(crate) fn load_cell_block<E: std::fmt::Display>(
    reader: &mut dyn OctreeReader<Error = E>,
    id: BlockId,
    paint: Option<crate::cells_glue::CellPaint>,
) -> Result<PointBlock, String> {
    let mut geometry = reader
        .read_geometry(id)
        .map_err(|error| error.to_string())?;
    // An attribute colour mode paints the points before the cells are built from them (R3-Q33).
    if let Some((selected, range)) = paint {
        geometry = paint_selected_attribute(reader, id, geometry, selected, range)?;
    }
    let mut attributes = Vec::new();
    if reader.has_attributes() {
        for name in ["intensity", "classification"] {
            let Some(index) = reader
                .metadata()
                .hierarchy()
                .attributes()
                .iter()
                .position(|descriptor| descriptor.name() == name)
            else {
                continue;
            };
            let index =
                u32::try_from(index).map_err(|_| "attribute schema is too large".to_owned())?;
            if reader
                .attribute_present(id, index)
                .map_err(|e| e.to_string())?
            {
                attributes.push(
                    reader
                        .read_attribute(id, index)
                        .map_err(|e| e.to_string())?,
                );
            }
        }
    }
    Ok(PointBlock::new(id, geometry, attributes))
}

#[cfg(test)]
#[path = "block_loading_tests.rs"]
mod tests;
