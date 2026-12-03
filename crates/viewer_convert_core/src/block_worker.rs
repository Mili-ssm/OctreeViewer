//! The worker side of a block pool: another wasm instance, with no store, plan or metadata, turns
//! the job bytes of one block into prepared-block bytes. What it needs once per conversion comes
//! in the context bytes; what it needs per block comes in the job bytes
//! ([`PlannedBlock::write_job`](crate::spatial::PlannedBlock::write_job)).

use viewer_core::CoordinateFrame;
use viewer_core::las::LasExtraByte;
use viewer_format::{BlockEncoder, OwnedBlockEncoder};

use crate::ConvertError;
use crate::blocks::{ConversionPlan, writer_options};
use crate::options::ConvertOptions;
use crate::pool_wire::{Input, protocol, put_u64};
use crate::spatial::BlockJob;

const CONTEXT_MAGIC: &[u8; 4] = b"BWC1";

pub struct BlockWorker {
    encoder: OwnedBlockEncoder,
    frame: CoordinateFrame,
}

impl BlockWorker {
    /// Appends the context a worker is built from. Layout (little endian): `BWC1`, the encoder
    /// context (`OwnedBlockEncoder::context_bytes`, which carries the metadata and with it the
    /// LAS Extra Byte descriptors every block shares) as a `u64` length and its bytes, then the
    /// coordinate frame origin as three `f64` bit patterns. On error `out` is left as it was.
    pub fn context_bytes(
        plan: &ConversionPlan,
        options: ConvertOptions,
        out: &mut Vec<u8>,
    ) -> Result<(), ConvertError> {
        let encoder = OwnedBlockEncoder::new(
            options.format_version(),
            plan.metadata.clone(),
            writer_options(options)?,
        )?;
        out.extend_from_slice(CONTEXT_MAGIC);
        let mut encoder_bytes = Vec::new();
        encoder.context_bytes(&mut encoder_bytes)?;
        put_u64(out, encoder_bytes.len() as u64);
        out.extend_from_slice(&encoder_bytes);
        for coordinate in plan.frame.origin() {
            put_u64(out, coordinate.to_bits());
        }
        Ok(())
    }

    /// Rebuilds a worker from [`Self::context_bytes`]. Malformed bytes are an error, never a panic.
    pub fn from_context(bytes: &[u8]) -> Result<Self, ConvertError> {
        let mut input = Input(bytes);
        if input.take(CONTEXT_MAGIC.len())? != CONTEXT_MAGIC {
            return Err(protocol("worker context header is not BWC1"));
        }
        let length = input.len()?;
        let encoder = OwnedBlockEncoder::from_context_bytes(input.take(length)?)?;
        let origin = [input.f64()?, input.f64()?, input.f64()?];
        input.finish()?;
        Ok(Self {
            encoder,
            frame: CoordinateFrame::new(origin)?,
        })
    }

    /// Appends the bytes of the prepared block (`PreparedPointBlock::to_bytes`) of `job`: the same
    /// bytes `prepare_planned_block` gives the coordinator for the block. On error `out` is
    /// left as it was.
    pub fn prepare(&self, job: &[u8], out: &mut Vec<u8>) -> Result<(), ConvertError> {
        let job = BlockJob::parse(job)?;
        let extras = self.encoder.metadata().las_extra_bytes();
        let described = extras.iter().map(LasExtraByte::byte_len).sum::<usize>();
        if described != usize::from(job.layout.extra_len()) {
            return Err(protocol(
                "block job extra bytes disagree with the descriptors",
            ));
        }
        let prepared = self.encoder.prepare(job.rows(extras, self.frame)?)?;
        prepared.to_bytes(out);
        Ok(())
    }
}

#[cfg(test)]
#[path = "block_worker_tests.rs"]
mod tests;
