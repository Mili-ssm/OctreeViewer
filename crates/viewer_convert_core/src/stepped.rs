//! The conversion as a sequence of steps: [`SteppedConversion::plan`] plans, each step prepares
//! and writes the next block of the plan, and [`SteppedConversion::finish`] publishes the pair.
//! [`crate::serial::convert_serial`] drives it with [`SteppedConversion::step_inline`]; the value
//! owns everything it needs between calls, so a host can keep it alive across calls.

use std::collections::VecDeque;
use std::io::{Seek, Write};

use viewer_format::{FormatWriter, OctreeWriter, OwnedBlockEncoder, PreparedPointBlock};

use crate::block_worker::BlockWorker;
use crate::blocks::{ConversionPlan, prepare_planned_block, split_writer, write_prepared};
use crate::error::ConvertError;
use crate::options::ConvertOptions;
use crate::pipeline::clock::Clock;
use crate::pipeline::point_source::{ByteSource, LasFactory, SourceFactory};
use crate::pipeline::spool_store::{PlanStore, StoredRead};
use crate::pool_wire::protocol;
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

/// What the pool may have in flight: jobs emitted by `next_job` and not yet applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepWindow {
    pub max_in_flight: u32,
    /// Bound on the input bytes of the jobs in flight plus their logical bytes, which bound the
    /// bytes of their results. One job is always admitted when none is in flight.
    pub max_bytes: u64,
}

pub struct SteppedConversion<S, W: Write + Seek> {
    store: S,
    plan: ConversionPlan,
    writer: FormatWriter<W>,
    encoder: OwnedBlockEncoder,
    options: ConvertOptions,
    epoch: u32,
    /// Next block of the plan to write.
    cursor: usize,
    /// Next block of the plan to hand out as a job; `cursor..emitted` are in flight.
    emitted: usize,
    /// Window cost of each job in flight, oldest first, and their sum.
    in_flight: VecDeque<u64>,
    in_flight_bytes: u64,
    /// Source points of the blocks written so far.
    processed: u64,
    /// Set when a step, a pool call or `fail` went wrong: the cursor may not have advanced, so
    /// going on could write a block twice, and a pool does not retry (ADR 0063).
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
            options,
            epoch,
            cursor: 0,
            emitted: 0,
            in_flight: VecDeque::new(),
            in_flight_bytes: 0,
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

    /// Runs `call` unless the conversion is dead; an error kills it.
    fn guarded<T>(
        &mut self,
        call: impl FnOnce(&mut Self) -> Result<T, ConvertError>,
    ) -> Result<T, ConvertError> {
        if self.failed {
            return Err(protocol("pool call after an error"));
        }
        let result = call(self);
        self.failed = result.is_err();
        result
    }

    fn step_inline_once(
        &mut self,
        on_progress: &mut dyn FnMut(ConversionProgress) -> bool,
    ) -> Result<Step, ConvertError> {
        if self.emitted != self.cursor {
            return Err(protocol("step_inline called with jobs in flight"));
        }
        let Some(block) = self.plan.blocks.get(self.cursor) else {
            return Ok(Step::Done);
        };
        let prepared = prepare_planned_block(&self.encoder, block, &self.store, self.plan.frame)?;
        write_prepared(&mut self.writer, block, prepared, &self.store)?;
        self.emitted += 1;
        self.advance(on_progress).map(Step::Job)
    }

    /// Counts the block at the cursor as written, moves on and reports progress.
    fn advance(
        &mut self,
        on_progress: &mut dyn FnMut(ConversionProgress) -> bool,
    ) -> Result<JobId, ConvertError> {
        let block = &self.plan.blocks[self.cursor];
        if block.is_source_points {
            self.processed += block.point_count() as u64;
        }
        let id = self.job_id(self.cursor)?;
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
        Ok(id)
    }

    fn job_id(&self, index: usize) -> Result<JobId, ConvertError> {
        Ok(JobId {
            epoch: self.epoch,
            index: u32::try_from(index).map_err(|_| ConvertError::SizeOverflow)?,
        })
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

/// The pool protocol: the coordinator hands blocks out as jobs, workers prepare them (see
/// [`BlockWorker`]) and the results are applied strictly in plan order. Any error, a rejected call
/// included, kills the conversion; the coordinator then tears the pool down.
impl<S: PlanStore + StoredRead, W: Write + Seek> SteppedConversion<S, W> {
    /// Appends the bytes a [`BlockWorker`] is built from.
    pub fn worker_context(&self, out: &mut Vec<u8>) -> Result<(), ConvertError> {
        if self.failed {
            return Err(protocol("pool call after an error"));
        }
        BlockWorker::context_bytes(&self.plan, self.options, out)
    }

    /// Writes the next job of the plan into `out`, or says to `Wait` for results to free the
    /// window, or `Done` once every block is applied. On anything but `Job`, `out` is as it was.
    pub fn next_job(
        &mut self,
        window: StepWindow,
        out: &mut Vec<u8>,
    ) -> Result<Step, ConvertError> {
        self.guarded(|this| this.next_job_once(window, out))
    }

    fn next_job_once(
        &mut self,
        window: StepWindow,
        out: &mut Vec<u8>,
    ) -> Result<Step, ConvertError> {
        let Some(block) = self.plan.blocks.get(self.emitted) else {
            return Ok(if self.cursor == self.plan.blocks.len() {
                Step::Done
            } else {
                Step::Wait
            });
        };
        let logical = block.payload_bytes()?;
        let busy = !self.in_flight.is_empty();
        let over = |bytes: u64| self.in_flight_bytes.saturating_add(bytes) > window.max_bytes;
        if busy && (self.in_flight.len() >= window.max_in_flight as usize || over(logical)) {
            return Ok(Step::Wait);
        }
        let id = self.job_id(self.emitted)?;
        let start = out.len();
        block.write_job(&self.store, out)?;
        let cost = ((out.len() - start) as u64).saturating_add(logical);
        if busy && over(cost) {
            out.truncate(start);
            return Ok(Step::Wait);
        }
        self.emitted += 1;
        self.in_flight.push_back(cost);
        self.in_flight_bytes = self.in_flight_bytes.saturating_add(cost);
        Ok(Step::Job(id))
    }

    /// The only job whose result is accepted now, or `None` when nothing is in flight.
    pub fn cursor(&self) -> Option<JobId> {
        if self.failed || self.cursor == self.emitted {
            return None;
        }
        self.job_id(self.cursor).ok()
    }

    /// Writes the block of `id` from the bytes of its prepared block. `id` must be `cursor()`.
    /// Progress is reported as `step_inline` does.
    pub fn apply_result(
        &mut self,
        id: JobId,
        prepared: &[u8],
        on_progress: &mut dyn FnMut(ConversionProgress) -> bool,
    ) -> Result<(), ConvertError> {
        self.guarded(|this| this.apply_result_once(id, prepared, on_progress))
    }

    fn apply_result_once(
        &mut self,
        id: JobId,
        prepared: &[u8],
        on_progress: &mut dyn FnMut(ConversionProgress) -> bool,
    ) -> Result<(), ConvertError> {
        if id.epoch != self.epoch {
            return Err(protocol("result of another conversion"));
        }
        if (id.index as usize) < self.cursor {
            return Err(protocol("result already applied"));
        }
        if self.cursor == self.emitted {
            return Err(protocol("result with no job in flight"));
        }
        if self.job_id(self.cursor)? != id {
            return Err(protocol("result out of plan order"));
        }
        let prepared = PreparedPointBlock::from_bytes(prepared)?;
        let block = &self.plan.blocks[self.cursor];
        if prepared.id() != block.id || prepared.point_count() != block.point_count() as u64 {
            return Err(protocol("result is for another block"));
        }
        // Releases the spool with the block that reads it last, which is the last one applied.
        write_prepared(&mut self.writer, block, prepared, &self.store)?;
        let cost = self.in_flight.pop_front().unwrap_or(0);
        self.in_flight_bytes -= cost;
        self.advance(on_progress)?;
        Ok(())
    }

    /// A worker failed on block `id`. `id` is validated like a result's: it must be a job in flight
    /// of this conversion. Valid or not, the conversion is dead afterwards: every later call but
    /// `store` and `cursor` is refused.
    pub fn fail(&mut self, id: JobId) -> Result<(), ConvertError> {
        if self.failed {
            return Err(protocol("pool call after an error"));
        }
        self.failed = true;
        if id.epoch != self.epoch {
            return Err(protocol("failure of another conversion"));
        }
        if !(self.cursor..self.emitted).contains(&(id.index as usize)) {
            return Err(protocol("failure of a job not in flight"));
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "stepped_tests.rs"]
mod tests;
