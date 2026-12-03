//! The conversion as a sequence of steps: [`SteppedConversion::plan`] plans, each step prepares
//! and writes the next block of the plan, and [`SteppedConversion::finish`] publishes the pair.
//! [`crate::serial::convert_serial`] drives it with [`SteppedConversion::step_inline`]; the value
//! owns everything it needs between calls, so a host can keep it alive across calls.

use std::io::{Seek, Write};

use viewer_format::{FormatWriter, OctreeWriter, OwnedBlockEncoder};

use crate::blocks::{ConversionPlan, prepare_planned_block, split_writer, write_prepared};
use crate::error::ConvertError;
use crate::options::ConvertOptions;
use crate::pipeline::clock::Clock;
use crate::pipeline::point_source::{ByteSource, LasFactory, SourceFactory};
use crate::pipeline::spool_store::PlanStore;
use crate::report::{ConversionProgress, ConversionStage, emit_progress};
use crate::serial::{PlanSummary, SerialOutput, progress};
use crate::spatial::build_spatial_plan_from_source;
use crate::spatial::estimate::inspect_source;
use crate::spatial::executor::SerialExecutor;

/// A block of one conversion: `epoch` as given to `plan`, `index` its position in the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobId {
    pub epoch: u32,
    pub index: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// A block was prepared and written.
    Job(JobId),
    /// Nothing can progress until a pending result arrives.
    Wait,
    /// Every block is written; call `finish`.
    Done,
}

pub struct SteppedConversion<S, W: Write + Seek> {
    store: S,
    plan: ConversionPlan,
    writer: FormatWriter<W>,
    encoder: OwnedBlockEncoder,
    epoch: u32,
    /// Next block of the plan to write.
    cursor: usize,
    /// Source points of the blocks written so far.
    processed: u64,
    /// Set when `step_inline` failed: the cursor may not have advanced, so going on could write
    /// a block twice.
    failed: bool,
}

impl<S: PlanStore, W: Write + Seek> SteppedConversion<S, W> {
    /// Plans the conversion and opens the writer. `bytes_written` in progress reports is always 0:
    /// only the host knows what reached storage.
    #[expect(
        clippy::too_many_arguments,
        reason = "the planning inputs of the conversion, as `convert_serial` takes them"
    )]
    pub fn plan<B: ByteSource, C: Clock>(
        input: &LasFactory<B>,
        store: S,
        clock: &C,
        options: ConvertOptions,
        geometry: W,
        attributes: W,
        epoch: u32,
        on_progress: &mut dyn FnMut(ConversionProgress) -> bool,
    ) -> Result<Self, ConvertError> {
        emit_progress(
            on_progress,
            progress(ConversionStage::InspectingInput, 0, 0),
            0,
        )?;
        let source = inspect_source(input)?.for_options(options)?;
        let full = input
            .split(1, 1)?
            .into_iter()
            .next()
            .expect("split returns at least one range");
        let mut first = input.open(full)?;
        emit_progress(
            on_progress,
            progress(ConversionStage::PlanningMetadata, 0, source.point_count),
            0,
        )?;
        let spatial = build_spatial_plan_from_source(
            &mut first,
            input,
            &source,
            options,
            &store,
            clock,
            &SerialExecutor,
            on_progress,
            false,
        )?;
        drop(first);
        let plan = ConversionPlan::from_spatial(spatial, source.frame);
        let (writer, writer_options) = split_writer(options, &plan.metadata, geometry, attributes)?;
        let encoder = OwnedBlockEncoder::new(
            options.format_version(),
            plan.metadata.clone(),
            writer_options,
        )?;
        emit_progress(
            on_progress,
            progress(
                ConversionStage::ReadingAndWritingBlocks,
                0,
                plan.point_count,
            ),
            0,
        )?;
        Ok(Self {
            store,
            plan,
            writer,
            encoder,
            epoch,
            cursor: 0,
            processed: 0,
            failed: false,
        })
    }

    /// Prepares and writes the next block in this call, without going through bytes. After an
    /// error the conversion is dead: later calls and `finish` return `PoolProtocol`.
    pub fn step_inline(
        &mut self,
        on_progress: &mut dyn FnMut(ConversionProgress) -> bool,
    ) -> Result<Step, ConvertError> {
        if self.failed {
            return Err(ConvertError::PoolProtocol {
                reason: "step_inline called after an error",
            });
        }
        let result = self.step_inline_once(on_progress);
        self.failed = result.is_err();
        result
    }

    fn step_inline_once(
        &mut self,
        on_progress: &mut dyn FnMut(ConversionProgress) -> bool,
    ) -> Result<Step, ConvertError> {
        let Some(block) = self.plan.blocks.get(self.cursor) else {
            return Ok(Step::Done);
        };
        let prepared = prepare_planned_block(&self.encoder, block, &self.store, self.plan.frame)?;
        write_prepared(&mut self.writer, block, prepared, &self.store)?;
        if block.is_source_points {
            self.processed += block.point_count() as u64;
        }
        let id = JobId {
            epoch: self.epoch,
            index: u32::try_from(self.cursor).map_err(|_| ConvertError::SizeOverflow)?,
        };
        self.cursor += 1;
        emit_progress(
            on_progress,
            progress(
                ConversionStage::ReadingAndWritingBlocks,
                self.processed,
                self.plan.point_count,
            ),
            self.processed,
        )?;
        Ok(Step::Job(id))
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    /// Checks the point count and publishes the pair. Every block must have been written.
    pub fn finish(self) -> Result<SerialOutput<W>, ConvertError> {
        let Self {
            plan,
            writer,
            cursor,
            processed,
            failed,
            ..
        } = self;
        if failed {
            return Err(ConvertError::PoolProtocol {
                reason: "finish called after an error",
            });
        }
        if cursor != plan.blocks.len() {
            return Err(ConvertError::PoolProtocol {
                reason: "finish called with blocks left to write",
            });
        }
        if processed != plan.point_count {
            return Err(ConvertError::PointCountMismatch {
                expected: plan.point_count,
                actual: processed,
            });
        }
        let (geometry, attributes) = OctreeWriter::finish_pair(writer)?;
        Ok(SerialOutput {
            geometry,
            attributes: attributes.expect("split writer returns its companion"),
            plan: PlanSummary {
                point_count: plan.point_count,
                block_count: plan.block_count,
                block_ids: plan.blocks.iter().map(|block| block.id).collect(),
                source_block_ids: plan.source_block_ids,
                estimated_peak_memory_bytes: plan.estimated_peak_memory_bytes,
                omitted_dimensions: plan.omitted_dimensions,
            },
        })
    }
}
