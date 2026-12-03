#![forbid(unsafe_code)]
//! Viewer orchestration and browser bindings for point import, conversion and presentation.
//! `ViewerController` manages in-memory scenes and `LodDataset` manages streamed blocks;
//! browser bindings adapt these contracts to workers, typed arrays and WebGPU surfaces.

#[cfg(any(target_arch = "wasm32", test))]
mod block_loading;
#[cfg(any(target_arch = "wasm32", test))]
mod cells_glue;
mod controller;
mod lod_dataset;
#[cfg(any(target_arch = "wasm32", test))]
mod lod_driver;
#[cfg(target_arch = "wasm32")]
mod lod_metadata;
mod lod_pages;
#[cfg(any(target_arch = "wasm32", test))]
mod lod_session;
#[cfg(any(target_arch = "wasm32", test))]
mod scene_builder;

pub use controller::{
    RenderInstanceSnapshot, ViewerConfig, ViewerController, ViewerError, ViewerStats,
};
pub use lod_dataset::{
    CellDraw, CellPlanStats, CellUpdate, CellUpdateConfig, CellUpdateStats, CutRestProbe,
    DatasetUnit, LodBuiltScene, LodCellUpdate, LodDataset, LodDatasetError, LodViewStats,
    LodViewUpdate, LodWorkStats, PoolAck, add_cell_levels, add_cell_nodes, draw_cell_cut,
};
pub use lod_pages::{DEFAULT_PAGE_BUDGET_BYTES, PageInsert, PageRelease};

#[cfg(target_arch = "wasm32")]
mod async_format_reader;
#[cfg(target_arch = "wasm32")]
mod bindings;
#[cfg(target_arch = "wasm32")]
mod block_worker;
#[cfg(target_arch = "wasm32")]
mod browser_io;
#[cfg(target_arch = "wasm32")]
mod core_convert;
#[cfg(target_arch = "wasm32")]
mod opfs;
#[cfg(target_arch = "wasm32")]
mod spool_host;

#[cfg(target_arch = "wasm32")]
pub use async_format_reader::{
    WasmAsyncFormatReader, WasmAsyncLodReadRequest, WasmAsyncLodReadResult, WasmAsyncReadBudget,
    WasmAsyncReadCancelToken, WasmPageGraft,
};
#[cfg(target_arch = "wasm32")]
pub use bindings::WasmBlockRequestScheduler;
#[cfg(target_arch = "wasm32")]
pub use bindings::{WasmSceneBuilder, WasmVoxelViewer};
#[cfg(target_arch = "wasm32")]
pub use block_worker::WasmBlockWorker;
#[cfg(target_arch = "wasm32")]
pub use core_convert::WasmCoreConverter;
